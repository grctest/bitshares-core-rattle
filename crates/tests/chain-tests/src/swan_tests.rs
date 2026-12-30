//! Port of `tests/tests/swan_tests.cpp`.
//!
//! The C++ fixture is `swan_fixture`; the state it keeps in members is
//! [`SwanState`] here.

use chain_core::account::AccountObject;
use chain_core::asset::{AssetBitassetDataObject, AssetObject};
use chain_core::market::CallOrderObject;
use chain_core::prelude::ObjectIdType;
use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
use protocol::asset::asset::Asset;
use protocol::types::ids::{AccountId, AssetId};

use crate::helpers::{
    borrow, create_bitasset_default, create_sell_order, force_settle, publish_feed,
    try_borrow, update_feed_producers,
};

/// The `swan_fixture` members.
pub struct SwanState {
    pub borrower: AccountId,
    pub borrower2: AccountId,
    pub feedproducer: AccountId,
    pub swan: AssetId,
    pub back: AssetId,
}

fn balance(fixture: &DatabaseFixture, who: AccountId, asset: AssetId) -> i64 {
    fixture.db.get_balance(who, asset).unwrap().amount.get()
}

/// `set_feed(usd, core)`.
pub fn set_feed(fixture: &mut DatabaseFixture, state: &SwanState, usd: i64, core: i64) {
    set_feed_with(fixture, state, usd, core, 1750, None)
}

/// `set_feed(usd, core, mcr, icr)`.
pub fn set_feed_with(
    fixture: &mut DatabaseFixture,
    state: &SwanState,
    usd: i64,
    core: i64,
    mcr: u16,
    icr: Option<u16>,
) {
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let core_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.maintenance_collateral_ratio = mcr;
    feed.settlement_price = protocol::asset::asset::Price::new(
        swan_object.amount(usd),
        core_object.amount(core),
    );
    publish_feed(fixture, state.swan, state.feedproducer, &feed, icr);
}

/// `standard_users()` and `standard_asset()`: the actors, their funds and the
/// swan asset.
pub fn standard_swan(fixture: &mut DatabaseFixture) -> SwanState {
    standard_swan_with(fixture, false)
}

/// [`standard_swan`] with the C++ `disable_bidding` argument.
pub fn standard_swan_with(fixture: &mut DatabaseFixture, disable_bidding: bool) -> SwanState {
    use parity_vectors::actors;
    actors!(*fixture, borrower, borrower2, feedproducer);
    let init_balance = 1_000_000i64;
    for who in [borrower.id, borrower2.id] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, AssetId::default()))
            .unwrap();
    }
    let swan = if disable_bidding {
        // The C++ sets the flag on the create operation, leaving the issuer
        // permissions alone (the flag is what the test disables).
        use protocol::asset::asset_ops::AssetCreateOperation;
        use protocol::core::operations::Operation;
        use protocol::types::permissions::IssuerPermissions;
        let mut creator = AssetCreateOperation::default();
        creator.issuer = feedproducer.id;
        creator.symbol = "USDBIT".to_string();
        creator.precision = 2;
        creator.common_options.max_supply =
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY);
        creator.common_options.core_exchange_rate = protocol::asset::asset::Price::new(
            Asset::new(1, AssetId::new(1).unwrap()),
            Asset::new(1, AssetId::default()),
        );
        creator.common_options.flags =
            IssuerPermissions::CHARGE_MARKET_FEE | IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
        creator.common_options.issuer_permissions = IssuerPermissions::CHARGE_MARKET_FEE;
        creator.bitasset_opts = Some(protocol::asset::asset_ops::BitassetOptions {
            short_backing_asset: AssetId::default(),
            ..protocol::asset::asset_ops::BitassetOptions::default()
        });
        let id = fixture.push_operation_object(Operation::AssetCreate(creator)).unwrap();
        AssetId::from_object_id(id).unwrap()
    } else {
        create_bitasset_default(fixture, "USDBIT", feedproducer.id)
    };
    update_feed_producers(fixture, swan, &[feedproducer.id]);
    SwanState {
        borrower: borrower.id,
        borrower2: borrower2.id,
        feedproducer: feedproducer.id,
        swan,
        back: AssetId::default(),
    }
}

/// `init_standard_swan(amount)`, returning the sell order id.
pub fn init_standard_swan(fixture: &mut DatabaseFixture, amount: i64) -> (SwanState, ObjectIdType) {
    let state = standard_swan(fixture);
    let order = trigger_swan(fixture, &state, amount);
    (state, order)
}

/// `trigger_swan(amount1, amount2)`: the 1:1 feed, the borrows and the sell
/// order that trigger a black swan. Returns the sell order id.
pub fn trigger_swan(fixture: &mut DatabaseFixture, state: &SwanState, amount: i64) -> ObjectIdType {
    let init_balance = 1_000_000i64;

    // 1:1 feed, 2:1 and 4:1 collateral.
    set_feed(fixture, &state, 1, 1);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    borrow(fixture, state.borrower, swan_object.amount(amount), back_object.amount(2 * amount));
    borrow(fixture, state.borrower2, swan_object.amount(amount), back_object.amount(4 * amount));
    assert_eq!(balance(fixture, state.borrower, state.swan), amount);
    assert_eq!(balance(fixture, state.borrower2, state.swan), amount);
    assert_eq!(balance(fixture, state.borrower, AssetId::default()), init_balance - 2 * amount);
    assert_eq!(balance(fixture, state.borrower2, AssetId::default()), init_balance - 4 * amount);

    // A sell order designed to trigger a black swan.
    set_feed(fixture, &state, 1, 2);
    let order = create_sell_order(
        fixture,
        state.borrower2,
        swan_object.amount(1),
        back_object.amount(3),
        maximum_time(),
        protocol::asset::asset::Price::unit_price(AssetId::default()),
    )
    .unwrap();
    assert_eq!(balance(fixture, state.borrower, state.swan), amount);
    assert_eq!(balance(fixture, state.borrower2, state.swan), amount - 1);
    assert_eq!(balance(fixture, state.borrower, AssetId::default()), init_balance - 2 * amount);
    assert!(fixture
        .db
        .get::<AssetBitassetDataObject>(fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap().to_object_id())
        .unwrap()
        .is_globally_settled());
    order
}

/// `swan_tests/black_swan`.
#[test]
fn black_swan() {
    use chain_core::helpers::TimePointSec;

    let mut fixture = DatabaseFixture::for_test("black_swan", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 1000);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();

    force_settle(&mut fixture, state.borrower, swan_object.amount(100)).unwrap();

    // Expire the feed.
    let lifetime = protocol::types::config::DEFAULT_PRICE_FEED_LIFETIME as u32;
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + lifetime);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    // Wait for hardfork 216.
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    // One more block: the hardfork checks compare the head time with the fork.
    fixture.generate_block();
    fixture.set_expiration();
    force_settle(&mut fixture, state.borrower, swan_object.amount(100)).unwrap();

    set_feed(&mut fixture, &state, 100, 150);
    // Cannot borrow after a black swan.
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    assert!(try_borrow(&mut fixture, state.borrower, swan_object.amount(1000), back_object.amount(2000)).is_err());
    fixture.trx_clear();
    fixture.generate_block();
}

/// `swan_tests/overflow`: a huge collateral bid does not overflow the margin
/// call accounting.
#[test]
fn overflow() {
    use chain_core::helpers::TimePointSec;
    use chain_core::market::{CallOrderIndex, CallOrderObject};
    use protocol::types::config::MAX_SHARE_SUPPLY;

    use crate::helpers::{bid_collateral, set_icr_for_asset};

    let mut fixture = DatabaseFixture::for_test("overflow", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let _ = set_icr_for_asset;

    // Past hardfork 216 (one more block: the fork compares head time).
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(2200), Asset::new(MAX_SHARE_SUPPLY - 1, state.swan));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(2100), swan_object.amount(1399));
    set_feed(&mut fixture, &state, 1, 2);

    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let call_of = |fixture: &DatabaseFixture, who: AccountId| -> Option<CallOrderObject> {
        let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
        let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
        ids.into_iter()
            .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok())
            .find(|order| order.borrower == who)
            .cloned()
    };
    assert_eq!(call_of(&fixture, state.borrower).unwrap().debt, 1);
    assert_eq!(call_of(&fixture, state.borrower2).unwrap().debt, 1399);
    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    assert!(!fixture
        .db
        .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
        .unwrap()
        .is_globally_settled());
    let _ = TimePointSec::default();
}

/// `swan_tests/bid_issue_1692`: a second collateral bid only needs the
/// difference, since the first bid is refunded when replaced.
#[test]
fn bid_issue_1692() {
    use chain_core::helpers::TimePointSec;

    use crate::helpers::{bid_collateral, try_bid_collateral};

    let mut fixture = DatabaseFixture::for_test("bid_issue_1692", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);

    let hardfork = chain_core::hardfork::hardfork_core_1692_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - 30), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let b2_balance = balance(&fixture, state.borrower2, state.back);

    bid_collateral(&mut fixture, state.borrower2, back_object.amount(1000), swan_object.amount(100));
    assert_eq!(balance(&fixture, state.borrower2, state.back), b2_balance - 1000);
    assert!(try_bid_collateral(&mut fixture, state.borrower2, back_object.amount(b2_balance), swan_object.amount(200)).is_err());
    assert!(try_bid_collateral(&mut fixture, state.borrower2, back_object.amount(b2_balance - 999), swan_object.amount(200)).is_err());

    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() + 30), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    bid_collateral(&mut fixture, state.borrower2, back_object.amount(b2_balance - 999), swan_object.amount(200));
    assert_eq!(balance(&fixture, state.borrower2, state.back), 999);
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(b2_balance), swan_object.amount(200));
    assert_eq!(balance(&fixture, state.borrower2, state.back), 0);
}

/// `swan_tests/revive_empty`: an empty globally-settled asset is revived at
/// the next maintenance interval.
#[test]
fn revive_empty() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;

    let mut fixture = DatabaseFixture::for_test("revive_empty", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, order) = init_standard_swan(&mut fixture, 1000);

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    force_settle(&mut fixture, state.borrower, swan_object.amount(1000)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(1000)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply,
        0
    );
    let bitasset_id = swan.bitasset_data_id.unwrap();
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
    let _ = TimePointSec::default();
}

/// `swan_tests/revive_recovered`: the asset is revived when the feed price
/// recovers.
///
/// The C++ reads the call orders through `database_api::get_call_orders`; the
/// same objects are read from the call order index here.
#[test]
fn revive_recovered() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::{CallOrderIndex, CallOrderObject};

    let mut fixture = DatabaseFixture::for_test("revive_recovered", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled()
    };

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 700, 800);
    assert!(settled(&fixture));
    set_feed(&mut fixture, &state, 701, 800);
    assert!(!settled(&fixture));

    let issuer = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().issuer;
    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].borrower, issuer);
    assert_eq!(calls[0].debt, 1400);
    assert_eq!(calls[0].collateral, 2800);

    fixture.generate_block();
}

/// `swan_tests/revive_recovered_with_bids`: bids do not prevent the revival
/// when the price recovers, and they are cleared by it.
#[test]
fn revive_recovered_with_bids() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::{CallOrderIndex, CallOrderObject, CollateralBidIndex};

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("revive_recovered_with_bids", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled()
    };
    set_feed(&mut fixture, &state, 700, 800);
    assert!(settled(&fixture));

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(10510), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(21000), swan_object.amount(1399));
    assert!(settled(&fixture));
    let bid_count = |fixture: &DatabaseFixture| {
        fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len()
    };
    assert_eq!(bid_count(&fixture), 2);

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 701, 800);
    assert!(!settled(&fixture));
    assert_eq!(bid_count(&fixture), 0);

    let issuer = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().issuer;
    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].borrower, issuer);
    assert_eq!(calls[0].debt, 1400);
    assert_eq!(calls[0].collateral, 2800);

    fixture.generate_block();
}

/// `swan_tests/revive_empty_with_bid`: a bid does not prevent the revival of
/// an empty asset.
#[test]
fn revive_empty_with_bid() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::market::{CallOrderIndex, CallOrderObject, CollateralBidIndex, LimitOrderObject};

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("revive_empty_with_bid", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let state = standard_swan(&mut fixture);

    set_feed(&mut fixture, &state, 1, 1);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    borrow(&mut fixture, state.borrower, swan_object.amount(1000), back_object.amount(2000));
    borrow(&mut fixture, state.borrower2, swan_object.amount(1000), back_object.amount(1967));

    set_feed(&mut fixture, &state, 1, 2);
    let order = create_sell_order(
        &mut fixture,
        state.borrower2,
        swan_object.amount(1),
        back_object.amount(3),
        maximum_time(),
        protocol::asset::asset::Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset(&fixture).is_globally_settled());

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    force_settle(&mut fixture, state.borrower, swan_object.amount(500)).unwrap();
    force_settle(&mut fixture, state.borrower, swan_object.amount(500)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(667)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(333)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let dynamic = |fixture: &DatabaseFixture| fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().clone();
    assert_eq!(dynamic(&fixture).current_supply, 0);
    assert_eq!(bitasset(&fixture).settlement_fund, 0);

    bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan));
    assert!(bitasset(&fixture).is_globally_settled());

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len(), 0);

    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert!(calls.iter().all(|call| call.borrower != state.borrower));
    assert!(calls.iter().all(|call| call.borrower != state.feedproducer));
}

/// `swan_tests/revive_empty_recovered`: the empty asset is revived when the
/// price recovers.
#[test]
fn revive_empty_recovered() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::market::{CallOrderIndex, CallOrderObject, LimitOrderObject};

    let mut fixture = DatabaseFixture::for_test("revive_empty_recovered", "swan_tests");
    let (state, order) = init_standard_swan(&mut fixture, 1000);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    force_settle(&mut fixture, state.borrower, swan_object.amount(1000)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(1000)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let bitasset_id = swan.bitasset_data_id.unwrap();
    assert_eq!(fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply, 0);
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset(&fixture).settlement_fund, 0);
    assert!(bitasset(&fixture).is_globally_settled());

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 1, 1);
    assert!(!bitasset(&fixture).is_globally_settled());

    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert!(calls.iter().all(|call| call.borrower != state.feedproducer));
}

/// `swan_tests/recollateralize_not_by_icr_before_hf_core_2290`: before 2290,
/// the revival is based on the maintenance ratio.
#[test]
fn recollateralize_not_by_icr_before_hf_core_2290() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::CollateralBidIndex;

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("recollateralize_not_by_icr_before_hf_core_2290", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2290_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval) * 2),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let bitasset_id = swan.bitasset_data_id.unwrap();
    let dynamic = |fixture: &DatabaseFixture| fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().clone();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(dynamic(&fixture).current_supply, 1400);
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());
    assert!(fixture.db.head_block_time() >= chain_core::hardfork::hardfork_bsip_77_time());

    set_feed_with(&mut fixture, &state, 1, 2, 1750, Some(1800));
    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(1051), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(2100), swan_object.amount(1399));
    assert_eq!(fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len(), 2);

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len(), 0);
    assert_eq!(dynamic(&fixture).current_supply, 1400);
}

/// `swan_tests/recollateralize_by_icr_after_hf_core_2290`: after 2290 the
/// revival needs the bids to cover the ICR.
#[test]
fn recollateralize_by_icr_after_hf_core_2290() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::CollateralBidIndex;

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("recollateralize_by_icr_after_hf_core_2290", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2290_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let bitasset_id = swan.bitasset_data_id.unwrap();
    let dynamic_data = |fixture: &DatabaseFixture| fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().clone();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let bids = |fixture: &DatabaseFixture| fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len();
    assert_eq!(dynamic_data(&fixture).current_supply, 1400);
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    // Not enough collateral: stays settled.
    set_feed_with(&mut fixture, &state, 1, 2, 1750, Some(1800));
    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(1051), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(2100), swan_object.amount(1399));
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(bitasset(&fixture).is_globally_settled());

    // Still not enough.
    set_feed_with(&mut fixture, &state, 1, 2, 1750, Some(1800));
    bid_collateral(&mut fixture, state.borrower, back_object.amount(1120), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(1122), swan_object.amount(700));
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(bitasset(&fixture).is_globally_settled());

    // Enough now.
    set_feed_with(&mut fixture, &state, 1, 2, 1750, Some(1800));
    bid_collateral(&mut fixture, state.borrower, back_object.amount(1121), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(1122), swan_object.amount(700));
    assert!(bitasset(&fixture).is_globally_settled());
    assert_eq!(bids(&fixture), 2);

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(bids(&fixture), 0);
    assert_eq!(dynamic_data(&fixture).current_supply, 1400);
}

/// `swan_tests/disable_collateral_bidding_test`: disabling bidding cancels the
/// existing bids, and enabling it allows them again.
#[test]
fn disable_collateral_bidding_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::CollateralBidIndex;
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{bid_collateral, try_bid_collateral};

    let mut fixture = DatabaseFixture::for_test("disable_collateral_bidding_test", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 2000);
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2281_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let swan = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let bitasset_id = swan(&fixture).bitasset_data_id.unwrap();
    let bids = |fixture: &DatabaseFixture| fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len();
    assert!(swan(&fixture).can_bid_collateral());

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(300), Asset::new(600, state.swan));
    assert_eq!(bids(&fixture), 2);

    // Disable collateral bidding.
    let update = |fixture: &mut DatabaseFixture, disable: bool| {
        let object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        if disable {
            options.flags |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
        } else {
            options.flags &= !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
        }
        fixture
            .push_operation_void(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: object.issuer,
                asset_to_update: state.swan,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .unwrap();
    };
    update(&mut fixture, true);
    assert!(!swan(&fixture).can_bid_collateral());
    // The existing bids are cancelled.
    assert_eq!(bids(&fixture), 0);
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
    assert!(try_bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan)).is_err());

    // Enable it again.
    update(&mut fixture, false);
    assert!(swan(&fixture).can_bid_collateral());
    bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(300), Asset::new(600, state.swan));
    assert_eq!(bids(&fixture), 2);

    fixture.generate_block();
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
}

/// `swan_tests/disable_collateral_bidding_cross_hardfork_test`: bids made
/// while bidding was disabled by a flag are canceled at hardfork 2281.
#[test]
fn disable_collateral_bidding_cross_hardfork_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::CollateralBidIndex;
    let mut fixture = DatabaseFixture::for_test("disable_collateral_bidding_cross_hardfork_test", "swan_tests");
    // The standard swan with bidding disabled from the start.
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let state = standard_swan_with(&mut fixture, true);
    let _order = trigger_swan(&mut fixture, &state, 2000);
    use crate::helpers::{bid_collateral, try_bid_collateral};
    let swan = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let bitasset_id = swan(&fixture).bitasset_data_id.unwrap();
    let bids = |fixture: &DatabaseFixture| fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len();
    assert!(!swan(&fixture).can_bid_collateral());

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(300), Asset::new(600, state.swan));
    assert_eq!(bids(&fixture), 2);
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());

    // Advance to hardfork 2281.
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2281_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    assert!(!swan(&fixture).can_bid_collateral());
    // The existing bids are cancelled.
    assert_eq!(bids(&fixture), 0);
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
    assert!(try_bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan)).is_err());

    fixture.generate_block();
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
}

/// `swan_tests/update_bitasset_after_gs`: the bitasset options can be updated
/// after global settlement only past hardfork 2282, and not the backing asset.
#[test]
fn update_bitasset_after_gs() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use chain_core::helpers::TimePointSec;
    use protocol::asset::asset_ops::AssetUpdateBitassetOperation;
    use protocol::core::operations::Operation;

    let mut fixture = DatabaseFixture::for_test("update_bitasset_after_gs", "swan_tests");
    let state = standard_swan_with(&mut fixture, true);
    let _order = trigger_swan(&mut fixture, &state, 2000);

    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2282_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    let swan = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let bitasset_id = swan(&fixture).bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let old_options = bitasset(&fixture).options.clone();

    let mut update = AssetUpdateBitassetOperation {
        issuer: swan(&fixture).issuer,
        asset_to_update: state.swan,
        new_options: old_options.clone(),
        ..AssetUpdateBitassetOperation::default()
    };
    update.new_options.feed_lifetime_sec += 1;
    fixture.trx.operations = vec![Operation::AssetUpdateBitasset(update.clone())];

    // Before the hardfork: rejected.
    assert!(fixture.push_transaction().is_err());
    assert_eq!(bitasset(&fixture).options.feed_lifetime_sec, old_options.feed_lifetime_sec);

    // Cross the hardfork.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert_eq!(bitasset(&fixture).options.feed_lifetime_sec, old_options.feed_lifetime_sec);
    assert!(bitasset(&fixture).is_globally_settled());

    // Now it succeeds.
    fixture.push_transaction().unwrap();
    assert_eq!(bitasset(&fixture).options.feed_lifetime_sec, old_options.feed_lifetime_sec + 1);
    assert!(bitasset(&fixture).is_globally_settled());
    fixture.generate_block();
    assert_eq!(bitasset(&fixture).options.feed_lifetime_sec, old_options.feed_lifetime_sec + 1);
    assert!(bitasset(&fixture).is_globally_settled());

    // The backing asset cannot be updated.
    let uia = fixture.create_user_issued_asset("MYUIA").unwrap();
    let mut update = update;
    update.new_options.short_backing_asset = uia;
    fixture.trx.operations = vec![Operation::AssetUpdateBitasset(update.clone())];
    assert!(fixture.push_transaction().is_err());
    assert_eq!(bitasset(&fixture).options.short_backing_asset, old_options.short_backing_asset);

    // Other options can.
    update.new_options.short_backing_asset = old_options.short_backing_asset;
    update.new_options.minimum_feeds += 2;
    update.new_options.force_settlement_delay_sec += 3;
    update.new_options.force_settlement_offset_percent += 4;
    update.new_options.maximum_force_settlement_volume += 5;
    update.new_options.extensions.value.initial_collateral_ratio = Some(1900);
    update.new_options.extensions.value.maintenance_collateral_ratio = Some(1800);
    update.new_options.extensions.value.maximum_short_squeeze_ratio = Some(1005);
    update.new_options.extensions.value.margin_call_fee_ratio = Some(10);
    update.new_options.extensions.value.force_settle_fee_percent = Some(20);
    fixture.trx.operations = vec![Operation::AssetUpdateBitasset(update)];
    fixture.push_transaction().unwrap();

    let check_result = |fixture: &DatabaseFixture| {
        let bitasset = bitasset(fixture);
        assert!(bitasset.is_globally_settled());
        assert_eq!(bitasset.options.feed_lifetime_sec, old_options.feed_lifetime_sec + 1);
        assert_eq!(bitasset.options.minimum_feeds, old_options.minimum_feeds + 2);
        assert_eq!(bitasset.options.force_settlement_delay_sec, old_options.force_settlement_delay_sec + 3);
        assert_eq!(bitasset.options.force_settlement_offset_percent, old_options.force_settlement_offset_percent + 4);
        assert_eq!(bitasset.options.maximum_force_settlement_volume, old_options.maximum_force_settlement_volume + 5);
        assert_eq!(bitasset.options.short_backing_asset, old_options.short_backing_asset);
        let extensions = bitasset.options.extensions.value;
        assert_eq!(extensions.initial_collateral_ratio, Some(1900));
        assert_eq!(extensions.maintenance_collateral_ratio, Some(1800));
        assert_eq!(extensions.maximum_short_squeeze_ratio, Some(1005));
        assert_eq!(extensions.margin_call_fee_ratio, Some(10));
        assert_eq!(extensions.force_settle_fee_percent, Some(20));
    };
    check_result(&fixture);
    fixture.generate_block();
    check_result(&fixture);
}

/// `swan_tests/black_swan_after_hf1270`.
#[test]
fn black_swan_after_hf1270() {
    use chain_core::helpers::TimePointSec;

    let mut fixture = DatabaseFixture::for_test("black_swan_after_hf1270", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, _order) = init_standard_swan(&mut fixture, 1000);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();

    force_settle(&mut fixture, state.borrower, swan_object.amount(100)).unwrap();

    // Expire the feed.
    let lifetime = protocol::types::config::DEFAULT_PRICE_FEED_LIFETIME as u32;
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + lifetime);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    // Wait for hardfork 216.
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    // One more block: the hardfork checks compare the head time with the fork.
    fixture.generate_block();
    fixture.set_expiration();
    force_settle(&mut fixture, state.borrower, swan_object.amount(100)).unwrap();

    set_feed(&mut fixture, &state, 100, 150);
    // Cannot borrow after a black swan.
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    assert!(try_borrow(&mut fixture, state.borrower, swan_object.amount(1000), back_object.amount(2000)).is_err());
    fixture.trx_clear();
    fixture.generate_block();
}

/// `swan_tests/revive_recovered_hf1270`: the asset is revived when the feed price
/// recovers.
///
/// The C++ reads the call orders through `database_api::get_call_orders`; the
/// same objects are read from the call order index here.
#[test]
fn revive_recovered_hf1270() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::{CallOrderIndex, CallOrderObject};

    let mut fixture = DatabaseFixture::for_test("revive_recovered_hf1270", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled()
    };

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 700, 800);
    assert!(settled(&fixture));
    set_feed(&mut fixture, &state, 701, 800);
    assert!(!settled(&fixture));

    let issuer = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().issuer;
    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].borrower, issuer);
    assert_eq!(calls[0].debt, 1400);
    assert_eq!(calls[0].collateral, 2800);

    fixture.generate_block();
}

/// `swan_tests/revive_empty_hf1270`: an empty globally-settled asset is revived at
/// the next maintenance interval.
#[test]
fn revive_empty_hf1270() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;

    let mut fixture = DatabaseFixture::for_test("revive_empty_hf1270", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, order) = init_standard_swan(&mut fixture, 1000);

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    force_settle(&mut fixture, state.borrower, swan_object.amount(1000)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(1000)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply,
        0
    );
    let bitasset_id = swan.bitasset_data_id.unwrap();
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
    let _ = TimePointSec::default();
}

/// `swan_tests/revive_empty_with_bid_hf1270`: a bid does not prevent the revival of
/// an empty asset.
#[test]
fn revive_empty_with_bid_hf1270() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::market::{CallOrderIndex, CallOrderObject, CollateralBidIndex, LimitOrderObject};

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("revive_empty_with_bid_hf1270", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let state = standard_swan(&mut fixture);

    set_feed(&mut fixture, &state, 1, 1);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    borrow(&mut fixture, state.borrower, swan_object.amount(1000), back_object.amount(2000));
    borrow(&mut fixture, state.borrower2, swan_object.amount(1000), back_object.amount(1967));

    set_feed(&mut fixture, &state, 1, 2);
    let order = create_sell_order(
        &mut fixture,
        state.borrower2,
        swan_object.amount(1),
        back_object.amount(3),
        maximum_time(),
        protocol::asset::asset::Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset(&fixture).is_globally_settled());

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    force_settle(&mut fixture, state.borrower, swan_object.amount(500)).unwrap();
    force_settle(&mut fixture, state.borrower, swan_object.amount(500)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(667)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(333)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let dynamic = |fixture: &DatabaseFixture| fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().clone();
    assert_eq!(dynamic(&fixture).current_supply, 0);
    assert_eq!(bitasset(&fixture).settlement_fund, 0);

    bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan));
    assert!(bitasset(&fixture).is_globally_settled());

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len(), 0);

    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert!(calls.iter().all(|call| call.borrower != state.borrower));
    assert!(calls.iter().all(|call| call.borrower != state.feedproducer));
}

/// `swan_tests/revive_empty_recovered_hf1270`: the empty asset is revived when the
/// price recovers.
#[test]
fn revive_empty_recovered_hf1270() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::market::{CallOrderIndex, CallOrderObject, LimitOrderObject};

    let mut fixture = DatabaseFixture::for_test("revive_empty_recovered_hf1270", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, order) = init_standard_swan(&mut fixture, 1000);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    force_settle(&mut fixture, state.borrower, swan_object.amount(1000)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(1000)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let bitasset_id = swan.bitasset_data_id.unwrap();
    assert_eq!(fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply, 0);
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset(&fixture).settlement_fund, 0);
    assert!(bitasset(&fixture).is_globally_settled());

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 1, 1);
    assert!(!bitasset(&fixture).is_globally_settled());

    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert!(calls.iter().all(|call| call.borrower != state.feedproducer));
}

/// `swan_tests/revive_recovered_with_bids_hf1270`: bids do not prevent the revival
/// when the price recovers, and they are cleared by it.
#[test]
fn revive_recovered_with_bids_hf1270() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::{CallOrderIndex, CallOrderObject, CollateralBidIndex};

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("revive_recovered_with_bids_hf1270", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled()
    };
    set_feed(&mut fixture, &state, 700, 800);
    assert!(settled(&fixture));

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(10510), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(21000), swan_object.amount(1399));
    assert!(settled(&fixture));
    let bid_count = |fixture: &DatabaseFixture| {
        fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len()
    };
    assert_eq!(bid_count(&fixture), 2);

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 701, 800);
    assert!(!settled(&fixture));
    assert_eq!(bid_count(&fixture), 0);

    let issuer = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().issuer;
    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].borrower, issuer);
    assert_eq!(calls[0].debt, 1400);
    assert_eq!(calls[0].collateral, 2800);

    fixture.generate_block();
}

/// `swan_tests/black_swan_after_hf2481`.
#[test]
fn black_swan_after_hf2481() {
    use chain_core::helpers::TimePointSec;

    let mut fixture = DatabaseFixture::for_test("black_swan_after_hf2481", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2481_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, _order) = init_standard_swan(&mut fixture, 1000);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();

    force_settle(&mut fixture, state.borrower, swan_object.amount(100)).unwrap();

    // Expire the feed.
    let lifetime = protocol::types::config::DEFAULT_PRICE_FEED_LIFETIME as u32;
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + lifetime);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    // Wait for hardfork 216.
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_216_time(), true, SKIP_ALL)
        .unwrap();
    // One more block: the hardfork checks compare the head time with the fork.
    fixture.generate_block();
    fixture.set_expiration();
    force_settle(&mut fixture, state.borrower, swan_object.amount(100)).unwrap();

    set_feed(&mut fixture, &state, 100, 150);
    // Cannot borrow after a black swan.
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    assert!(try_borrow(&mut fixture, state.borrower, swan_object.amount(1000), back_object.amount(2000)).is_err());
    fixture.trx_clear();
    fixture.generate_block();
}


/// `swan_tests/hf2281_asset_permissions_flags_test`: the
/// `disable_collateral_bidding` flag and permission for each asset kind.
#[test]
fn hf2281_asset_permissions_flags_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::AdditionalAssetOptions;
    use protocol::asset::asset_ops::{AssetUpdateOperation, BitassetOptions};
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::permissions::{IssuerPermissions, UIA_ASSET_ISSUER_PERMISSION_MASK};

    let mut fixture = DatabaseFixture::for_test("hf2281_asset_permissions_flags_test", "swan_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2281_time();
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();

    let price = protocol::asset::asset::Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    // PM and MPA can be created with the bit in flags; a UIA cannot.
    fixture.create_prediction_market("TESTPMTEST", sam.id, 0, IssuerPermissions::DISABLE_COLLATERAL_BIDDING as u16, 5, AssetId::default()).unwrap();
    fixture
        .create_bitasset("TESTBITTEST", sam.id, 0, IssuerPermissions::DISABLE_COLLATERAL_BIDDING, 5, AssetId::default(), fc_base::safe::Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    assert!(fixture
        .create_user_issued_asset_with("TESTUIA", sam.id, IssuerPermissions::DISABLE_COLLATERAL_BIDDING, price, 2, 0, AdditionalAssetOptions::default())
        .is_err());

    let pm = fixture.create_prediction_market("TESTPM", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE as u16, 5, AssetId::default()).unwrap();
    let mpa = fixture.create_bitasset("TESTBIT", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), fc_base::safe::Safe::new(MAX_SHARE_SUPPLY), None, None).unwrap();
    let uia = crate::helpers::create_uia(&mut fixture, "TESTUIA", sam.id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();

    let update_op = |fixture: &DatabaseFixture, asset: AssetId, change: &dyn Fn(&mut protocol::asset::asset_ops::AssetOptions)| {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        change(&mut options);
        AssetUpdateOperation {
            issuer: sam.id,
            asset_to_update: asset,
            new_options: options,
            ..AssetUpdateOperation::default()
        }
    };

    // PM and MPA accept the flag and the permission, by push and by proposal.
    for asset in [pm, mpa] {
        for change in [
            &(|options: &mut protocol::asset::asset_ops::AssetOptions| options.flags |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING) as &dyn Fn(&mut protocol::asset::asset_ops::AssetOptions),
            &(|options: &mut protocol::asset::asset_ops::AssetOptions| options.issuer_permissions |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING),
        ] {
            let op = update_op(&fixture, asset, change);
            fixture.push_operation_void(Operation::AssetUpdate(op.clone())).unwrap();
            crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(op), sam.id).unwrap();
        }
    }
    // A UIA rejects the push but accepts the proposal.
    for change in [
        &(|options: &mut protocol::asset::asset_ops::AssetOptions| options.flags |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING) as &dyn Fn(&mut protocol::asset::asset_ops::AssetOptions),
        &(|options: &mut protocol::asset::asset_ops::AssetOptions| options.issuer_permissions |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING),
    ] {
        let op = update_op(&fixture, uia, change);
        assert!(fixture.push_operation(Operation::AssetUpdate(op.clone())).is_err());
        crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(op), sam.id).unwrap();
    }

    // A UIA cannot be created with the permission bit, by push or proposal.
    let mut create = protocol::asset::asset_ops::AssetCreateOperation::default();
    create.issuer = sam.id;
    create.symbol = "SAMCOIN".to_string();
    create.precision = 2;
    create.common_options.core_exchange_rate = price;
    create.common_options.max_supply = fc_base::safe::Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.market_fee_percent = 100;
    create.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    create.common_options.issuer_permissions =
        UIA_ASSET_ISSUER_PERMISSION_MASK | IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    assert!(fixture.push_operation(Operation::AssetCreate(create.clone())).is_err());
    assert!(crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create.clone()), sam.id).is_err());
    // Without it, the UIA is created.
    create.common_options.issuer_permissions = UIA_ASSET_ISSUER_PERMISSION_MASK;
    fixture.push_operation(Operation::AssetCreate(create.clone())).unwrap();

    // A MPA accepts it.
    create.symbol = "SAMMPA".to_string();
    create.common_options.issuer_permissions =
        UIA_ASSET_ISSUER_PERMISSION_MASK | IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    create.bitasset_opts = Some(BitassetOptions::default());
    fixture.push_operation(Operation::AssetCreate(create.clone())).unwrap();
    crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create.clone()), sam.id).unwrap();

    // A PM accepts it.
    create.symbol = "SAMPM".to_string();
    create.precision = 5;
    create.is_prediction_market = true;
    create.common_options.issuer_permissions = UIA_ASSET_ISSUER_PERMISSION_MASK
        | IssuerPermissions::GLOBAL_SETTLE
        | IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    fixture.push_operation(Operation::AssetCreate(create.clone())).unwrap();
    crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create), sam.id).unwrap();

    fixture.generate_block();
}

/// `swan_tests/hf2281_asset_owner_permission_test`: the owner may clear the
/// `disable_collateral_bidding` flag only when the permission is enabled and
/// the supply is zero.
#[test]
fn hf2281_asset_owner_permission_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{AssetOptions, AssetUpdateOperation};
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("hf2281_asset_owner_permission_test", "swan_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2281_time();
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder);
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();
    fixture.fund(feeder.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();

    let mpa = fixture
        .create_bitasset("TESTBIT", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), fc_base::safe::Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    let can_bid = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().can_bid_collateral();
    assert!(can_bid(&fixture));

    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mpa_object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(mpa_object.amount(1), Asset::new(1, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    let update = |fixture: &mut DatabaseFixture,
                  change: &dyn Fn(&mut AssetOptions)|
     -> Result<(), chain_core::database::ChainError> {
        let object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        change(&mut options);
        fixture
            .push_operation(Operation::AssetUpdate(AssetUpdateOperation {
                issuer: sam.id,
                asset_to_update: mpa,
                new_options: options,
                ..AssetUpdateOperation::default()
            }))
            .map(|_| ())
    };

    // Set the flag.
    update(&mut fixture, &|options| options.flags |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING).unwrap();
    assert!(!can_bid(&fixture));
    // Enable the permission.
    update(&mut fixture, &|options| options.issuer_permissions |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING).unwrap();
    assert!(!can_bid(&fixture));
    // The owner cannot clear the flag while the permission is enabled.
    assert!(update(&mut fixture, &|options| options.flags &= !IssuerPermissions::DISABLE_COLLATERAL_BIDDING).is_err());
    assert!(!can_bid(&fixture));
    // Disable the permission.
    update(&mut fixture, &|options| options.issuer_permissions &= !IssuerPermissions::DISABLE_COLLATERAL_BIDDING).unwrap();
    assert!(!can_bid(&fixture));
    // Now the owner can clear the flag.
    update(&mut fixture, &|options| options.flags &= !IssuerPermissions::DISABLE_COLLATERAL_BIDDING).unwrap();
    assert!(can_bid(&fixture));

    // Some debt.
    borrow(&mut fixture, sam.id, mpa_object.amount(1000), Asset::new(2000, AssetId::default()));
    // Enable the permission again.
    update(&mut fixture, &|options| options.issuer_permissions |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING).unwrap();
    assert!(can_bid(&fixture));
    // Setting the flag now throws.
    assert!(update(&mut fixture, &|options| options.flags |= IssuerPermissions::DISABLE_COLLATERAL_BIDDING).is_err());
    assert!(can_bid(&fixture));
    // The permission cannot be enabled with a non-zero supply.
    assert!(update(&mut fixture, &|options| options.issuer_permissions &= !IssuerPermissions::DISABLE_COLLATERAL_BIDDING).is_err());
    assert!(can_bid(&fixture));

    fixture.generate_block();
    let _ = Asset::default();
}

/// `swan_tests/black_swan_issue_346` (and 350): the settlement orders and the
/// order matching around a black swan.
#[test]
fn black_swan_issue_346() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::ForceSettlementIndex;
    use chain_core::market::LimitOrderObject;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};

    use crate::helpers::{borrow, create_bitasset_default, create_sell_order, force_settle, publish_feed, try_borrow, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("black_swan_issue_346", "swan_tests");
    actors!(fixture, buyer, seller, borrower, borrower2, settler, feeder);
    let core = AssetId::default();
    let init_balance = 1_000_000i64;
    let actors = [buyer.id, seller.id, borrower.id, borrower2.id, settler.id, feeder.id];

    let mut top_up = |fixture: &mut DatabaseFixture| {
        for actor in actors {
            let bal = fixture.db.get_balance(actor, core).unwrap().amount.get();
            if bal < init_balance {
                fixture.transfer(AccountId::default(), actor, Asset::new(init_balance - bal, core)).unwrap();
            } else if bal > init_balance {
                fixture.transfer(actor, AccountId::default(), Asset::new(bal - init_balance, core)).unwrap();
            }
        }
    };

    let mut trial = 0;
    let mut setup_asset = |fixture: &mut DatabaseFixture| {
        let asset = create_bitasset_default(fixture, &format!("USDBIT{trial}X"), feeder.id);
        update_feed_producers(fixture, asset, &[feeder.id]);
        let bitasset_id = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().bitasset_data_id.unwrap();
        assert!(!fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
        trial += 1;
        asset
    };

    let set_price = |fixture: &mut DatabaseFixture, asset: AssetId, settlement: Price| {
        let mut feed = PriceFeed::default();
        feed.settlement_price = settlement;
        feed.core_exchange_rate = settlement;
        publish_feed(fixture, asset, feeder.id, &feed, None);
    };

    let wait_for_settlement = |fixture: &mut DatabaseFixture| {
        let settlement_date = {
            let index = fixture.db.get_index_type::<ForceSettlementIndex>().unwrap();
            let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
            ids.into_iter()
                .filter_map(|id| fixture.db.get::<chain_core::market::ForceSettlementObject>(id).ok().map(|order| order.settlement_date))
                .max()
        };
        let Some(date) = settlement_date else { return };
        fixture.generate_blocks_until(date, true, SKIP_ALL).unwrap();
        let index_len = |fixture: &DatabaseFixture| fixture.db.get_index_type::<ForceSettlementIndex>().unwrap().indices().by_id.len();
        assert!(index_len(fixture) > 0);
        fixture.generate_block();
        assert_eq!(index_len(fixture), 0);
    };

    // Part 1: a price drop followed by force settlement.
    {
        let bitusd = setup_asset(&mut fixture);
        top_up(&mut fixture);
        let obj = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
        set_price(&mut fixture, bitusd, Price::new(obj.amount(1), Asset::new(5, core)));
        borrow(&mut fixture, borrower.id, obj.amount(100), Asset::new(1000, core));
        fixture.transfer(borrower.id, settler.id, obj.amount(100)).unwrap();

        let bitasset_id = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap();
        let settled = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled();
        assert!(!settled(&fixture));
        set_price(&mut fixture, bitusd, Price::new(obj.amount(1), Asset::new(50, core)));
        assert!(settled(&fixture));
        assert!(try_borrow(&mut fixture, borrower2.id, obj.amount(100), Asset::new(10000, core)).is_err());
        force_settle(&mut fixture, settler.id, obj.amount(100)).unwrap();
        wait_for_settlement(&mut fixture);
    }

    // Part 2: issue 350.
    {
        let bitusd = setup_asset(&mut fixture);
        top_up(&mut fixture);
        let obj = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().clone();
        set_price(&mut fixture, bitusd, Price::new(obj.amount(40), Asset::new(1000, core)));
        borrow(&mut fixture, borrower.id, obj.amount(100), Asset::new(5000, core));
        fixture.transfer(borrower.id, seller.id, obj.amount(100)).unwrap();
        // At $0.019: not matched.
        let order_019 = create_sell_order(&mut fixture, seller.id, obj.amount(39), Asset::new(2000, core), maximum_time(), Price::unit_price(core)).unwrap();
        // At $0.020: matched.
        let order_020 = create_sell_order(&mut fixture, seller.id, obj.amount(40), Asset::new(2000, core), maximum_time(), Price::unit_price(core)).unwrap();
        set_price(&mut fixture, bitusd, Price::new(obj.amount(21), Asset::new(1000, core)));
        // Matching the $0.019 order black-swans, which is intended (issue 346).
        let bitasset_id = fixture.db.get::<AssetObject>(bitusd.to_object_id()).unwrap().bitasset_data_id.unwrap();
        assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
        assert!(fixture.db.find::<LimitOrderObject>(order_019).unwrap().is_some());
        assert!(fixture.db.find::<LimitOrderObject>(order_020).unwrap().is_none());
    }
}

/// `swan_tests/revive_recovered_with_bids_not_by_icr_before_hf_core_2290`:
/// before core-2290 the asset is revived by the ballot price, not the ICR.
#[test]
fn revive_recovered_with_bids_not_by_icr_before_hf_core_2290() {
    use app_core::database_api::DatabaseApi;
    use chain_core::asset::AssetDynamicDataObject;
    use chain_core::helpers::TimePointSec;

    use crate::helpers::{bid_collateral, AppFixture};

    let mut fixture = DatabaseFixture::for_test(
        "revive_recovered_with_bids_not_by_icr_before_hf_core_2290",
        "swan_tests",
    );
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2290_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval) * 2),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();

    let swan_asset = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone()
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let bitasset_id = swan_asset(fixture).bitasset_data_id.unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .clone()
    };
    assert_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(
                swan_asset(&fixture).dynamic_asset_data_id.to_object_id()
            )
            .unwrap()
            .current_supply,
        1400
    );
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    // BSIP-77 has passed: the feed carries MCR 1750 and ICR 1800.
    set_feed_with(&mut fixture, &state, 700, 800, 1750, Some(1800));
    assert!(bitasset(&fixture).is_globally_settled());

    // Bids do not revive it before core-2290.
    bid_collateral(&mut fixture, state.borrower, Asset::new(10_510, AssetId::default()), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(21_000, AssetId::default()), Asset::new(1399, state.swan));
    assert!(bitasset(&fixture).is_globally_settled());

    let symbol = swan_asset(&fixture).symbol.clone();
    let issuer = swan_asset(&fixture).issuer;
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let bids = api.get_collateral_bids(&symbol, 100, 0).unwrap();
        assert_eq!(bids.len(), 2);
    });

    // The price recovers: it is revived regardless of the bids.
    set_feed_with(&mut app_fixture.fixture, &state, 701, 800, 1750, Some(1800));
    assert!(!bitasset(&app_fixture.fixture).is_globally_settled());
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let bids = api.get_collateral_bids(&symbol, 100, 0).unwrap();
        assert!(bids.is_empty());
        let calls = api.get_call_orders(&symbol, 100).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].borrower, issuer);
        assert_eq!(calls[0].debt, 1400);
        assert_eq!(calls[0].collateral, 2800);
    });
    app_fixture.fixture.generate_block();
}

/// `swan_tests/revive_recovered_with_bids_by_icr_after_hf_core_2290`: after
/// core-2290 the asset is revived by the ICR, at a higher ballot price.
#[test]
fn revive_recovered_with_bids_by_icr_after_hf_core_2290() {
    use app_core::database_api::DatabaseApi;
    use chain_core::asset::AssetDynamicDataObject;
    use chain_core::helpers::TimePointSec;

    use crate::helpers::{bid_collateral, AppFixture};

    let mut fixture = DatabaseFixture::for_test(
        "revive_recovered_with_bids_by_icr_after_hf_core_2290",
        "swan_tests",
    );
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2290_time();
    fixture
        .generate_blocks_until(
            TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let swan_asset = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone()
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let bitasset_id = swan_asset(fixture).bitasset_data_id.unwrap();
        fixture
            .db
            .get::<AssetBitassetDataObject>(bitasset_id.to_object_id())
            .unwrap()
            .clone()
    };
    assert_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(swan_asset(&fixture).dynamic_asset_data_id.to_object_id())
            .unwrap()
            .current_supply,
        1400
    );
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    set_feed_with(&mut fixture, &state, 700, 800, 1750, Some(1800));
    assert!(bitasset(&fixture).is_globally_settled());
    bid_collateral(&mut fixture, state.borrower, Asset::new(10_510, AssetId::default()), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(21_000, AssetId::default()), Asset::new(1399, state.swan));
    assert!(bitasset(&fixture).is_globally_settled());

    let symbol = swan_asset(&fixture).symbol.clone();
    let issuer = swan_asset(&fixture).issuer;
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert_eq!(api.get_collateral_bids(&symbol, 100, 0).unwrap().len(), 2);
    });

    // The bids do not revive it: the ICR must be satisfied.
    for price in [701, 720] {
        set_feed_with(&mut app_fixture.fixture, &state, price, 800, 1750, Some(1800));
        assert!(bitasset(&app_fixture.fixture).is_globally_settled());
        app_fixture.with_app(|app| {
            let api = DatabaseApi::new(app);
            assert_eq!(api.get_collateral_bids(&symbol, 100, 0).unwrap().len(), 2);
        });
    }
    set_feed_with(&mut app_fixture.fixture, &state, 721, 800, 1750, Some(1800));
    assert!(!bitasset(&app_fixture.fixture).is_globally_settled());
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids(&symbol, 100, 0).unwrap().is_empty());
        let calls = api.get_call_orders(&symbol, 100).unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].borrower, issuer);
        assert_eq!(calls[0].debt, 1400);
        assert_eq!(calls[0].collateral, 2800);
    });
    app_fixture.fixture.generate_block();
}

/// `swan_tests/recollateralize`: collateral bids before the hardfork fail,
/// then various bid validation checks, revival of a globally settled swan by
/// bids plus a recovered price feed, and `get_collateral_bids` paging.
#[test]
fn recollateralize() {
    use app_core::database_api::DatabaseApi;
    use chain_core::asset::AssetDynamicDataObject;
    use chain_core::helpers::TimePointSec;
    use protocol::asset::asset::Price;

    use crate::helpers::{bid_collateral, create_bitasset_default, try_bid_collateral, AppFixture};

    let mut fixture = DatabaseFixture::for_test("recollateralize", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let core = AssetId::default();
    let swan_object = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone()
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let id = swan_object(fixture).bitasset_data_id.unwrap();
        fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
    };
    let wait_for_maintenance = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.generate_block();
    };

    // Bids are rejected before the core-2481 hardfork.
    assert!(try_bid_collateral(
        &mut fixture, state.borrower2,
        Asset::new(1000, core), Asset::new(100, state.swan),
    ).is_err());
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let b2_balance = balance(&fixture, state.borrower2, core);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1000, core), Asset::new(100, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance - 1000);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(2000, core), Asset::new(200, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance - 2000);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1000, core), Asset::new(0, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance);

    for (to_bid, to_cover) in [
        (Asset::new(100, state.swan), Asset::new(100, core)),
        (Asset::new(0, core), Asset::new(0, state.swan)),
        (Asset::new(0, core), Asset::new(100, state.swan)),
        (Asset::new(b2_balance + 100, core), Asset::new(100, state.swan)),
    ] {
        assert!(try_bid_collateral(&mut fixture, state.borrower2, to_bid, to_cover).is_err());
    }
    fixture.trx.operations.clear();

    // A live bitasset cannot be bid on, and wrong collateral is rejected.
    let bitcny = create_bitasset_default(&mut fixture, "CNYBIT", state.feedproducer);
    assert!(try_bid_collateral(&mut fixture, state.borrower2, Asset::new(100, core), Asset::new(100, bitcny)).is_err());
    update_feed_producers(&mut fixture, bitcny, &[state.feedproducer]);
    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, bitcny), Asset::new(1, core));
    publish_feed(&mut fixture, bitcny, state.feedproducer, &feed, None);
    borrow(&mut fixture, state.borrower2, Asset::new(100, bitcny), Asset::new(1000, core));
    assert!(try_bid_collateral(&mut fixture, state.borrower2, Asset::new(100, bitcny), Asset::new(100, state.swan)).is_err());

    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(swan_object(&fixture).dynamic_asset_data_id.to_object_id()).unwrap().current_supply,
        1400
    );
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    // No revival without a price feed.
    bid_collateral(&mut fixture, state.borrower, Asset::new(1400, core), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1400, core), Asset::new(700, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // No revival when the cover is insufficient.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1400, core), Asset::new(600, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // No revival when some bids have a bad swan price.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1050, core), Asset::new(700, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // With the full cover, the collateral bids are visible through the API.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower, Asset::new(1051, core), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(2100, core), Asset::new(1399, state.swan));
    let symbol = swan_object(&fixture).symbol.clone();
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids("BTS", 100, 0).is_err());
        let bids = api.get_collateral_bids(&symbol, 100, 1).unwrap();
        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].bidder, state.borrower2);
        let bids = api.get_collateral_bids(&symbol, 1, 0).unwrap();
        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].bidder, state.borrower);
        let bids = api.get_collateral_bids(&symbol, 100, 0).unwrap();
        assert_eq!(bids.len(), 2);
        assert_eq!(bids[0].bidder, state.borrower);
        assert_eq!(bids[1].bidder, state.borrower2);
    });
    assert!(bitasset(&app_fixture.fixture).is_globally_settled());
    wait_for_maintenance(&mut app_fixture.fixture);
    assert!(!bitasset(&app_fixture.fixture).is_globally_settled());
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids(&symbol, 100, 0).unwrap().is_empty());
    });
}

/// Core-2481 `INVOKE` variant: create the black swan before the fork, then
/// advance past core-2481 before checking revival.
#[test]
fn revive_recovered_hf2481() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::{CallOrderIndex, CallOrderObject};

    let mut fixture = DatabaseFixture::for_test("revive_recovered_hf2481", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2481_time(), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled()
    };

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 700, 800);
    assert!(settled(&fixture));
    set_feed(&mut fixture, &state, 701, 800);
    assert!(!settled(&fixture));

    let issuer = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().issuer;
    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].borrower, issuer);
    assert_eq!(calls[0].debt, 1400);
    assert_eq!(calls[0].collateral, 2800);

    fixture.generate_block();
}

/// Core-2481 `INVOKE` variant: create the black swan before the fork, then
/// advance past core-2481 before checking revival.
#[test]
fn revive_empty_hf2481() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::helpers::TimePointSec;
    use chain_core::market::LimitOrderObject;

    let mut fixture = DatabaseFixture::for_test("revive_empty_hf2481", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2481_time(), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let (state, order) = init_standard_swan(&mut fixture, 1000);

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    force_settle(&mut fixture, state.borrower, swan_object.amount(1000)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(1000)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply,
        0
    );
    let bitasset_id = swan.bitasset_data_id.unwrap();
    assert!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled());
    let _ = TimePointSec::default();
}

/// Core-2481 `INVOKE` variant: create the black swan before the fork, then
/// advance past core-2481 before checking revival.
#[test]
fn revive_empty_with_bid_hf2481() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::market::{CallOrderIndex, CallOrderObject, CollateralBidIndex, LimitOrderObject};

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("revive_empty_with_bid_hf2481", "swan_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2481_time(), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let state = standard_swan(&mut fixture);

    set_feed(&mut fixture, &state, 1, 1);
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let back_object = fixture.db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
    borrow(&mut fixture, state.borrower, swan_object.amount(1000), back_object.amount(2000));
    borrow(&mut fixture, state.borrower2, swan_object.amount(1000), back_object.amount(1967));

    set_feed(&mut fixture, &state, 1, 2);
    let order = create_sell_order(
        &mut fixture,
        state.borrower2,
        swan_object.amount(1),
        back_object.amount(3),
        maximum_time(),
        protocol::asset::asset::Price::unit_price(AssetId::default()),
    )
    .unwrap();
    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset(&fixture).is_globally_settled());

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    force_settle(&mut fixture, state.borrower, swan_object.amount(500)).unwrap();
    force_settle(&mut fixture, state.borrower, swan_object.amount(500)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(667)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(333)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let dynamic = |fixture: &DatabaseFixture| fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().clone();
    assert_eq!(dynamic(&fixture).current_supply, 0);
    assert_eq!(bitasset(&fixture).settlement_fund, 0);

    bid_collateral(&mut fixture, state.borrower, back_object.amount(3000), Asset::new(700, state.swan));
    assert!(bitasset(&fixture).is_globally_settled());

    // Revive at the next maintenance interval.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(!bitasset(&fixture).is_globally_settled());
    assert_eq!(fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len(), 0);

    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert!(calls.iter().all(|call| call.borrower != state.borrower));
    assert!(calls.iter().all(|call| call.borrower != state.feedproducer));
}

/// Core-2481 `INVOKE` variant: create the black swan before the fork, then
/// advance past core-2481 before checking revival.
#[test]
fn revive_empty_recovered_hf2481() {
    use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
    use chain_core::market::{CallOrderIndex, CallOrderObject, LimitOrderObject};

    let mut fixture = DatabaseFixture::for_test("revive_empty_recovered_hf2481", "swan_tests");
    let (state, order) = init_standard_swan(&mut fixture, 1000);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2481_time(), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let order_object = fixture.db.get::<LimitOrderObject>(order).unwrap().clone();
    fixture.cancel_limit_order(&order_object).unwrap();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    force_settle(&mut fixture, state.borrower, swan_object.amount(1000)).unwrap();
    force_settle(&mut fixture, state.borrower2, swan_object.amount(1000)).unwrap();

    let swan = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    let dynamic_id = swan.dynamic_asset_data_id;
    let bitasset_id = swan.bitasset_data_id.unwrap();
    assert_eq!(fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply, 0);
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset(&fixture).settlement_fund, 0);
    assert!(bitasset(&fixture).is_globally_settled());

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 1, 1);
    assert!(!bitasset(&fixture).is_globally_settled());

    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert!(calls.iter().all(|call| call.borrower != state.feedproducer));
}

/// Core-2481 `INVOKE` variant: create the black swan before the fork, then
/// advance past core-2481 before checking revival.
#[test]
fn revive_recovered_with_bids_hf2481() {
    use chain_core::asset::AssetBitassetDataObject;
    use chain_core::market::{CallOrderIndex, CallOrderObject, CollateralBidIndex};

    use crate::helpers::bid_collateral;

    let mut fixture = DatabaseFixture::for_test("revive_recovered_with_bids_hf2481", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2481_time(), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let bitasset_id = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let settled = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().is_globally_settled()
    };
    set_feed(&mut fixture, &state, 700, 800);
    assert!(settled(&fixture));

    let back_object = fixture.db.get::<AssetObject>(state.back.to_object_id()).unwrap().clone();
    let swan_object = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone();
    bid_collateral(&mut fixture, state.borrower, back_object.amount(10510), swan_object.amount(700));
    bid_collateral(&mut fixture, state.borrower2, back_object.amount(21000), swan_object.amount(1399));
    assert!(settled(&fixture));
    let bid_count = |fixture: &DatabaseFixture| {
        fixture.db.get_index_type::<CollateralBidIndex>().unwrap().indices().by_id.len()
    };
    assert_eq!(bid_count(&fixture), 2);

    // Revive after the price recovers.
    set_feed(&mut fixture, &state, 701, 800);
    assert!(!settled(&fixture));
    assert_eq!(bid_count(&fixture), 0);

    let issuer = fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().issuer;
    let index = fixture.db.get_index_type::<CallOrderIndex>().unwrap();
    let ids: Vec<_> = index.indices().by_id.iter().map(|(_, id)| *id).collect();
    let calls: Vec<CallOrderObject> = ids
        .into_iter()
        .filter_map(|id| fixture.db.get::<CallOrderObject>(id).ok().cloned())
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].borrower, issuer);
    assert_eq!(calls[0].debt, 1400);
    assert_eq!(calls[0].collateral, 2800);

    fixture.generate_block();
}

/// `swan_tests/recollateralize_hf1270`: collateral bids before the hardfork fail,
/// then various bid validation checks, revival of a globally settled swan by
/// bids plus a recovered price feed, and `get_collateral_bids` paging.
#[test]
fn recollateralize_hf1270() {
    use app_core::database_api::DatabaseApi;
    use chain_core::asset::AssetDynamicDataObject;
    use chain_core::helpers::TimePointSec;
    use protocol::asset::asset::Price;

    use crate::helpers::{bid_collateral, create_bitasset_default, try_bid_collateral, AppFixture};

    let mut fixture = DatabaseFixture::for_test("{name}", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let core = AssetId::default();
    let swan_object = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone()
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let id = swan_object(fixture).bitasset_data_id.unwrap();
        fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
    };
    let wait_for_maintenance = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.generate_block();
    };

    // Bids are rejected before the core-2481 hardfork.
    assert!(try_bid_collateral(
        &mut fixture, state.borrower2,
        Asset::new(1000, core), Asset::new(100, state.swan),
    ).is_err());
    let hardfork = chain_core::hardfork::hardfork_core_1270_time();
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let b2_balance = balance(&fixture, state.borrower2, core);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1000, core), Asset::new(100, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance - 1000);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(2000, core), Asset::new(200, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance - 2000);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1000, core), Asset::new(0, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance);

    for (to_bid, to_cover) in [
        (Asset::new(100, state.swan), Asset::new(100, core)),
        (Asset::new(0, core), Asset::new(0, state.swan)),
        (Asset::new(0, core), Asset::new(100, state.swan)),
        (Asset::new(b2_balance + 100, core), Asset::new(100, state.swan)),
    ] {
        assert!(try_bid_collateral(&mut fixture, state.borrower2, to_bid, to_cover).is_err());
    }
    fixture.trx.operations.clear();

    // A live bitasset cannot be bid on, and wrong collateral is rejected.
    let bitcny = create_bitasset_default(&mut fixture, "CNYBIT", state.feedproducer);
    assert!(try_bid_collateral(&mut fixture, state.borrower2, Asset::new(100, core), Asset::new(100, bitcny)).is_err());
    update_feed_producers(&mut fixture, bitcny, &[state.feedproducer]);
    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, bitcny), Asset::new(1, core));
    publish_feed(&mut fixture, bitcny, state.feedproducer, &feed, None);
    borrow(&mut fixture, state.borrower2, Asset::new(100, bitcny), Asset::new(1000, core));
    assert!(try_bid_collateral(&mut fixture, state.borrower2, Asset::new(100, bitcny), Asset::new(100, state.swan)).is_err());

    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(swan_object(&fixture).dynamic_asset_data_id.to_object_id()).unwrap().current_supply,
        1400
    );
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    // No revival without a price feed.
    bid_collateral(&mut fixture, state.borrower, Asset::new(1400, core), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1400, core), Asset::new(700, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // No revival when the cover is insufficient.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1400, core), Asset::new(600, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // No revival when some bids have a bad swan price.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1050, core), Asset::new(700, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // With the full cover, the collateral bids are visible through the API.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower, Asset::new(1051, core), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(2100, core), Asset::new(1399, state.swan));
    let symbol = swan_object(&fixture).symbol.clone();
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids("BTS", 100, 0).is_err());
        let bids = api.get_collateral_bids(&symbol, 100, 1).unwrap();
        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].bidder, state.borrower2);
        let bids = api.get_collateral_bids(&symbol, 1, 0).unwrap();
        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].bidder, state.borrower);
        let bids = api.get_collateral_bids(&symbol, 100, 0).unwrap();
        assert_eq!(bids.len(), 2);
        assert_eq!(bids[0].bidder, state.borrower);
        assert_eq!(bids[1].bidder, state.borrower2);
    });
    assert!(bitasset(&app_fixture.fixture).is_globally_settled());
    wait_for_maintenance(&mut app_fixture.fixture);
    assert!(!bitasset(&app_fixture.fixture).is_globally_settled());
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids(&symbol, 100, 0).unwrap().is_empty());
    });
}

/// `swan_tests/recollateralize_hf2481`: collateral bids before the hardfork fail,
/// then various bid validation checks, revival of a globally settled swan by
/// bids plus a recovered price feed, and `get_collateral_bids` paging.
#[test]
fn recollateralize_hf2481() {
    use app_core::database_api::DatabaseApi;
    use chain_core::asset::AssetDynamicDataObject;
    use chain_core::helpers::TimePointSec;
    use protocol::asset::asset::Price;

    use crate::helpers::{bid_collateral, create_bitasset_default, try_bid_collateral, AppFixture};

    let mut fixture = DatabaseFixture::for_test("{name}", "swan_tests");
    let (state, _order) = init_standard_swan(&mut fixture, 700);
    let core = AssetId::default();
    let swan_object = |fixture: &DatabaseFixture| {
        fixture.db.get::<AssetObject>(state.swan.to_object_id()).unwrap().clone()
    };
    let bitasset = |fixture: &DatabaseFixture| {
        let id = swan_object(fixture).bitasset_data_id.unwrap();
        fixture.db.get::<AssetBitassetDataObject>(id.to_object_id()).unwrap().clone()
    };
    let wait_for_maintenance = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.generate_block();
    };

    // Bids are rejected before the core-2481 hardfork.
    assert!(try_bid_collateral(
        &mut fixture, state.borrower2,
        Asset::new(1000, core), Asset::new(100, state.swan),
    ).is_err());
    let hardfork = chain_core::hardfork::hardfork_core_2481_time();
    let mi = fixture.db.get_global_properties().parameters.maintenance_interval;
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(mi)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    let b2_balance = balance(&fixture, state.borrower2, core);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1000, core), Asset::new(100, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance - 1000);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(2000, core), Asset::new(200, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance - 2000);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1000, core), Asset::new(0, state.swan));
    assert_eq!(balance(&fixture, state.borrower2, core), b2_balance);

    for (to_bid, to_cover) in [
        (Asset::new(100, state.swan), Asset::new(100, core)),
        (Asset::new(0, core), Asset::new(0, state.swan)),
        (Asset::new(0, core), Asset::new(100, state.swan)),
        (Asset::new(b2_balance + 100, core), Asset::new(100, state.swan)),
    ] {
        assert!(try_bid_collateral(&mut fixture, state.borrower2, to_bid, to_cover).is_err());
    }
    fixture.trx.operations.clear();

    // A live bitasset cannot be bid on, and wrong collateral is rejected.
    let bitcny = create_bitasset_default(&mut fixture, "CNYBIT", state.feedproducer);
    assert!(try_bid_collateral(&mut fixture, state.borrower2, Asset::new(100, core), Asset::new(100, bitcny)).is_err());
    update_feed_producers(&mut fixture, bitcny, &[state.feedproducer]);
    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.settlement_price = Price::new(Asset::new(1, bitcny), Asset::new(1, core));
    publish_feed(&mut fixture, bitcny, state.feedproducer, &feed, None);
    borrow(&mut fixture, state.borrower2, Asset::new(100, bitcny), Asset::new(1000, core));
    assert!(try_bid_collateral(&mut fixture, state.borrower2, Asset::new(100, bitcny), Asset::new(100, state.swan)).is_err());

    assert_eq!(
        fixture.db.get::<AssetDynamicDataObject>(swan_object(&fixture).dynamic_asset_data_id.to_object_id()).unwrap().current_supply,
        1400
    );
    assert_eq!(bitasset(&fixture).settlement_fund, 2800);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    // No revival without a price feed.
    bid_collateral(&mut fixture, state.borrower, Asset::new(1400, core), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1400, core), Asset::new(700, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // No revival when the cover is insufficient.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1400, core), Asset::new(600, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // No revival when some bids have a bad swan price.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower2, Asset::new(1050, core), Asset::new(700, state.swan));
    wait_for_maintenance(&mut fixture);
    assert!(bitasset(&fixture).is_globally_settled());

    // With the full cover, the collateral bids are visible through the API.
    set_feed(&mut fixture, &state, 1, 2);
    bid_collateral(&mut fixture, state.borrower, Asset::new(1051, core), Asset::new(700, state.swan));
    bid_collateral(&mut fixture, state.borrower2, Asset::new(2100, core), Asset::new(1399, state.swan));
    let symbol = swan_object(&fixture).symbol.clone();
    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids("BTS", 100, 0).is_err());
        let bids = api.get_collateral_bids(&symbol, 100, 1).unwrap();
        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].bidder, state.borrower2);
        let bids = api.get_collateral_bids(&symbol, 1, 0).unwrap();
        assert_eq!(bids.len(), 1);
        assert_eq!(bids[0].bidder, state.borrower);
        let bids = api.get_collateral_bids(&symbol, 100, 0).unwrap();
        assert_eq!(bids.len(), 2);
        assert_eq!(bids[0].bidder, state.borrower);
        assert_eq!(bids[1].bidder, state.borrower2);
    });
    assert!(bitasset(&app_fixture.fixture).is_globally_settled());
    wait_for_maintenance(&mut app_fixture.fixture);
    assert!(!bitasset(&app_fixture.fixture).is_globally_settled());
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        assert!(api.get_collateral_bids(&symbol, 100, 0).unwrap().is_empty());
    });
}
