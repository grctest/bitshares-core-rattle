//! Port of `tests/tests/simple_maker_taker_fee_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE(simple_maker_taker_fee_tests,
//! simple_maker_taker_database_fixture)`, whose fixture only adds operation
//! builders; the port builds the operations inline.
//!
//! The cases exercise BSIP-81 maker/taker market fees: before the hard fork a
//! taker fee can not be set, after it an asset's taker fee defaults to its
//! maker fee, and a fill charges the maker's asset with its maker fee and the
//! taker's asset with its taker fee.

use chain_core::database::{ChainError, Database};
use chain_core::hardfork::{hardfork_615_time, hardfork_bsip_81_time};
use chain_core::market::LimitOrderObject;
use chain_core::prelude::AbstractObject;
use parity_vectors::actors::Actor;
use parity_vectors::database_fixture::{
    AdditionalAssetOptions, DatabaseFixture, SKIP_ALL, object_id_from_result,
};
use parity_vectors::{actors, check, check_eq, require_throw};
use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::AssetUpdateOperation;
use protocol::asset::fee_schedule::OperationFee;
use protocol::auth::account::AccountUpdateOperation;
use protocol::core::operations::Operation;
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::core::transaction::ProcessedTransaction;
use protocol::core::operations::OpWrapper;
use protocol::types::config::{MAX_SHARE_SUPPLY, ONE_PERCENT, TEMP_ACCOUNT};
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::{borrow, create_bitasset_default, publish_feed, update_feed_producers};
use crate::test_setup::fixture_for;

/// `GRAPHENE_100_PERCENT`.
const HUNDRED_PERCENT: i64 = 10_000;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `asset_object::amount(n)`.
fn amount(fixture: &DatabaseFixture, asset: AssetId, value: i64) -> Asset {
    fixture.asset(asset).unwrap().amount(value)
}

/// The fixture's `price(asset(1, asset_id_type(1)), asset(1))`.
fn test_price() -> Price {
    Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    )
}

/// `get_balance(account, asset)`.
fn balance(fixture: &DatabaseFixture, account: AccountId, asset: AssetId) -> i64 {
    fixture.get_balance(account, asset)
}

fn order_exists(fixture: &DatabaseFixture, id: ObjectIdType) -> bool {
    fixture
        .db
        .find::<LimitOrderObject>(id)
        .unwrap()
        .is_some()
}

/// `asset_object::dynamic_asset_data_id(db).accumulated_fees`.
fn accumulated_fees(fixture: &DatabaseFixture, asset: AssetId) -> i64 {
    let dynamic_id = fixture.asset(asset).unwrap().dynamic_asset_data_id;
    fixture
        .db
        .get::<chain_core::asset::AssetDynamicDataObject>(dynamic_id.to_object_id())
        .unwrap()
        .accumulated_fees
}

/// `asset_object::options.extensions.value.taker_fee_percent`.
fn taker_fee(fixture: &DatabaseFixture, asset: AssetId) -> Option<u16> {
    fixture
        .asset(asset)
        .unwrap()
        .options
        .extensions
        .value
        .taker_fee_percent
}

/// `db.current_fee_schedule().set_fee(op)` for one typed operation.
fn fee_for<Op: OperationFee>(fixture: &DatabaseFixture, op: &mut Op) -> Asset {
    let schedule = fixture.db.current_fee_schedule().clone();
    schedule
        .set_fee(op, &Price::unit_price(AssetId::default()))
        .unwrap()
}

/// `set_expiration`, `set_fees`, sign and `PUSH_TX(db, trx)` (skip 0), then
/// clear the pending transaction and its signatures.
fn push_trx(
    fixture: &mut DatabaseFixture,
    key: Option<&platform_crypto::ecc::PrivateKey>,
) -> Result<ProcessedTransaction, ChainError> {
    fixture.set_expiration();
    fixture.set_fees();
    if let Some(key) = key {
        fixture.sign(key);
    }
    let result = fixture.push_transaction_with(Database::SKIP_NOTHING);
    fixture.trx_clear();
    result
}

/// `create_user_issued_asset(name, issuer, charge_market_fee, price, precision,
/// market_fee_percent)`, with an optional taker fee extension.
fn create_uia_with_fees(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
    precision: u8,
    market_fee_percent: u16,
    taker_fee_percent: Option<u16>,
) -> AssetId {
    let mut additional = AdditionalAssetOptions::default();
    additional.value.taker_fee_percent = taker_fee_percent;
    fixture
        .create_user_issued_asset_with(
            name,
            issuer,
            IssuerPermissions::CHARGE_MARKET_FEE,
            test_price(),
            precision,
            market_fee_percent,
            additional,
        )
        .unwrap()
}

/// The C++ `create_user_issued_asset_operation` of the custom fixture: a UIA
/// create with a maker fee and a taker fee extension.
fn make_create_op(
    name: &str,
    issuer: AccountId,
    maker_fee_percent: u16,
    taker_fee_percent: u16,
) -> protocol::asset::asset_ops::AssetCreateOperation {
    let mut create_op = protocol::asset::asset_ops::AssetCreateOperation {
        issuer,
        symbol: name.to_string(),
        precision: 2,
        ..protocol::asset::asset_ops::AssetCreateOperation::default()
    };
    create_op.common_options.max_supply =
        protocol::asset::asset::ShareType::new(MAX_SHARE_SUPPLY);
    create_op.common_options.core_exchange_rate = test_price();
    create_op.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    create_op.common_options.issuer_permissions = IssuerPermissions::CHARGE_MARKET_FEE;
    create_op.common_options.market_fee_percent = maker_fee_percent;
    create_op.common_options.extensions.value.taker_fee_percent = Some(taker_fee_percent);
    create_op
}

/// `create_sell_operation(user, amount, recv)`: a limit order create with the
/// maximum expiration and the unit fee core exchange rate.
fn make_sell_operation(user: AccountId, amount: Asset, recv: Asset) -> protocol::asset::market::LimitOrderCreateOperation {
    protocol::asset::market::LimitOrderCreateOperation {
        seller: user,
        amount_to_sell: amount,
        min_to_receive: recv,
        ..Default::default()
    }
}

/// Push one limit order with its fee, signed by `key`; return the order id and
/// the fee that was paid.
fn place_order(
    fixture: &mut DatabaseFixture,
    user: AccountId,
    key: &platform_crypto::ecc::PrivateKey,
    amount: Asset,
    recv: Asset,
) -> (ObjectIdType, Asset) {
    let mut op = make_sell_operation(user, amount, recv);
    let fee = fee_for(fixture, &mut op);
    fixture.trx.operations = vec![Operation::LimitOrderCreate(op)];
    fixture.sign(key);
    let processed = fixture.push_transaction_with(Database::SKIP_NOTHING).unwrap();
    fixture.trx_clear();
    let id = object_id_from_result(processed.operation_results[0].clone()).unwrap();
    (id, fee)
}

/// [`place_order`] with its asset arguments evaluated before the fixture is
/// borrowed mutably.
macro_rules! place_order {
    ($fixture:expr, $user:expr, $key:expr, $amount:expr, $recv:expr $(,)?) => {{
        let amount = $amount;
        let recv = $recv;
        place_order(&mut $fixture, $user, $key, amount, recv)
    }};
}

/// [`borrow`] with its asset arguments evaluated before the fixture is
/// borrowed mutably.
macro_rules! borrow_asset {
    ($fixture:expr, $who:expr, $what:expr, $collateral:expr $(,)?) => {{
        let who = $who;
        let what = $what;
        let collateral = $collateral;
        borrow(&mut $fixture, who, what, collateral)
    }};
}

/// Set an asset's options: the taker fee and, optionally, its maker fee.
fn update_asset_options(
    fixture: &mut DatabaseFixture,
    asset: AssetId,
    issuer: AccountId,
    key: &platform_crypto::ecc::PrivateKey,
    taker_fee_percent: Option<u16>,
    market_fee_percent: Option<u16>,
) -> Result<ProcessedTransaction, ChainError> {
    let mut options = fixture.asset(asset).unwrap().options.clone();
    options.extensions.value.taker_fee_percent = taker_fee_percent;
    if let Some(market) = market_fee_percent {
        options.market_fee_percent = market;
    }
    let mut op = AssetUpdateOperation {
        issuer,
        asset_to_update: asset,
        new_options: options,
        ..AssetUpdateOperation::default()
    };
    op.fee = fee_for(fixture, &mut op);
    fixture.trx.operations = vec![Operation::AssetUpdate(op)];
    push_trx(fixture, Some(key))
}

/// A proposal create for one operation, with the C++ review period and
/// expiration.
fn make_proposal(
    fixture: &DatabaseFixture,
    op: Operation,
    review_period_seconds: u32,
    buffer_seconds: u32,
) -> ProposalCreateOperation {
    ProposalCreateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        expiration_time: protocol::core::base::TimePointSec::new(
            fixture.head_block_time().sec_since_epoch() + review_period_seconds + buffer_seconds,
        ),
        proposed_ops: vec![OpWrapper { op }],
        review_period_seconds: Some(review_period_seconds),
        ..ProposalCreateOperation::default()
    }
}

fn advance(fixture: &mut DatabaseFixture, timestamp: protocol::core::base::TimePointSec) {
    fixture.generate_blocks_until(timestamp, true, SKIP_ALL).unwrap();
}

/// `simple_maker_taker_fee_tests/setting_taker_fees_uia`.
#[test]
fn setting_taker_fees_uia() {
    let mut fixture = fixture_for("setting_taker_fees_uia", "simple_maker_taker_fee_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, jill, izzy);
    let issuer_id = jill.id;
    let issuer_private_key = jill.private_key.clone();
    let _ = izzy;

    let market_fee_percent = 20 * ONE_PERCENT as u16;
    let jillcoin = create_uia_with_fees(&mut fixture, "JCOIN", issuer_id, 2, market_fee_percent, None);

    // Before HF, test inability to set taker fees.
    let mut uop = AssetUpdateOperation {
        issuer: issuer_id,
        asset_to_update: jillcoin,
        new_options: fixture.asset(jillcoin).unwrap().options.clone(),
        ..AssetUpdateOperation::default()
    };
    let new_taker_fee_percent = uop.new_options.market_fee_percent / 2;
    uop.new_options.extensions.value.taker_fee_percent = Some(new_taker_fee_percent);
    uop.fee = fee_for(&fixture, &mut uop);
    fixture.trx.operations = vec![Operation::AssetUpdate(uop.clone())];
    require_throw!(push_trx(&mut fixture, Some(&issuer_private_key)));
    check!(taker_fee(&fixture, jillcoin).is_none());

    // Before HF, an asset update with a taker fee inside a proposal is
    // rejected too.
    {
        fixture.trx_clear();
        fixture.set_expiration();
        let mut uop = uop.clone();
        uop.new_options.extensions.value.taker_fee_percent =
            Some(new_taker_fee_percent.wrapping_mul(2));
        let cop = make_proposal(&fixture, Operation::AssetUpdate(uop), 86400, 60 * 60);
        fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
        require_throw!(fixture.push_transaction_with(Database::SKIP_NOTHING));
        check!(taker_fee(&fixture, jillcoin).is_none());
    }

    // Before HF, an asset create with a taker fee inside a proposal is
    // rejected too.
    {
        fixture.trx_clear();
        fixture.set_expiration();
        let maker_fee_percent = 10 * ONE_PERCENT as u16;
        let taker_fee_percent = 2 * ONE_PERCENT as u16;
        let create_op = make_create_op("JCOIN2", issuer_id, maker_fee_percent, taker_fee_percent);
        let cop = make_proposal(&fixture, Operation::AssetCreate(create_op), 86400, 60 * 60);
        fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
        require_throw!(fixture.push_transaction_with(Database::SKIP_NOTHING));
    }

    // Advance to activate the hard fork.
    advance(&mut fixture, hardfork_bsip_81_time());
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    // After HF the default value is still not set.
    check!(taker_fee(&fixture, jillcoin).is_none());

    // After HF, an invalid taker fee is rejected.
    let mut uop = AssetUpdateOperation {
        issuer: issuer_id,
        asset_to_update: jillcoin,
        new_options: fixture.asset(jillcoin).unwrap().options.clone(),
        ..AssetUpdateOperation::default()
    };
    uop.new_options.extensions.value.taker_fee_percent = Some((HUNDRED_PERCENT + 1) as u16);
    uop.fee = fee_for(&fixture, &mut uop);
    fixture.trx.operations = vec![Operation::AssetUpdate(uop.clone())];
    require_throw!(push_trx(&mut fixture, Some(&issuer_private_key)));

    // After HF, new values can be set.
    uop.new_options.extensions.value.taker_fee_percent = Some(new_taker_fee_percent);
    uop.fee = fee_for(&fixture, &mut uop);
    fixture.trx.operations = vec![Operation::AssetUpdate(uop.clone())];
    push_trx(&mut fixture, Some(&issuer_private_key)).unwrap();
    check_eq!(taker_fee(&fixture, jillcoin), Some(new_taker_fee_percent));

    // After HF, a taker fee in an update proposal is accepted; the change
    // applies when the proposal is approved.
    {
        fixture.trx_clear();
        fixture.set_expiration();
        let alternate_taker_fee_percent = new_taker_fee_percent.wrapping_mul(2);
        let mut uop = uop.clone();
        uop.new_options.extensions.value.taker_fee_percent = Some(alternate_taker_fee_percent);
        let cop = make_proposal(&fixture, Operation::AssetUpdate(uop), 86400, 60 * 60);
        fixture.trx.operations = vec![Operation::ProposalCreate(cop.clone())];
        let processed = fixture.push_transaction_with(Database::SKIP_NOTHING).unwrap();
        fixture.trx_clear();

        // Not changed yet.
        check_eq!(taker_fee(&fixture, jillcoin), Some(new_taker_fee_percent));

        let pid = protocol::types::ids::ProposalId::from_object_id(
            object_id_from_result(processed.operation_results[0].clone()).unwrap(),
        )
        .unwrap();
        let mut pup = ProposalUpdateOperation {
            fee_paying_account: jill.id,
            proposal: pid,
            ..ProposalUpdateOperation::default()
        };
        pup.active_approvals_to_add.insert(jill.id);
        fixture.trx.operations = vec![Operation::ProposalUpdate(pup)];
        push_trx(&mut fixture, Some(&jill.private_key.clone())).unwrap();

        advance(&mut fixture, cop.expiration_time);
        check_eq!(taker_fee(&fixture, jillcoin), Some(alternate_taker_fee_percent));
    }

    // After HF, a taker fee in a create proposal is accepted; the asset
    // exists only when the proposal is approved.
    {
        fixture.trx_clear();
        fixture.set_expiration();
        let maker_fee_percent = 10 * ONE_PERCENT as u16;
        let taker_fee_percent = 2 * ONE_PERCENT as u16;
        let create_op = make_create_op("JCOIN2", issuer_id, maker_fee_percent, taker_fee_percent);
        let cop = make_proposal(&fixture, Operation::AssetCreate(create_op), 86400, 60 * 60);
        fixture.trx.operations = vec![Operation::ProposalCreate(cop.clone())];
        let processed = fixture.push_transaction_with(Database::SKIP_NOTHING).unwrap();

        // The asset does not exist yet.
        check!(fixture.get_asset("JCOIN2").is_err());

        fixture.trx_clear();
        let pid = protocol::types::ids::ProposalId::from_object_id(
            object_id_from_result(processed.operation_results[0].clone()).unwrap(),
        )
        .unwrap();
        let mut pup = ProposalUpdateOperation {
            fee_paying_account: jill.id,
            proposal: pid,
            ..ProposalUpdateOperation::default()
        };
        pup.active_approvals_to_add.insert(jill.id);
        fixture.trx.operations = vec![Operation::ProposalUpdate(pup)];
        push_trx(&mut fixture, Some(&jill.private_key.clone())).unwrap();

        advance(&mut fixture, cop.expiration_time);

        let jcoin2 = fixture.get_asset("JCOIN2").expect("the proposal created JCOIN2");
        check_eq!(taker_fee(&fixture, jcoin2), Some(taker_fee_percent));
        check_eq!(fixture.asset(jcoin2).unwrap().options.market_fee_percent, maker_fee_percent);
    }
}

/// `simple_maker_taker_fee_tests/setting_taker_fees_smart_asset`.
#[test]
fn setting_taker_fees_smart_asset() {
    let mut fixture = fixture_for("setting_taker_fees_smart_asset", "simple_maker_taker_fee_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, smartissuer, feedproducer);
    let _ = feedproducer;

    let smartbit = create_bitasset_default(&mut fixture, "SMARTBIT", smartissuer.id);
    // Obtain the asset after a block so the final object is committed.
    fixture.generate_block();
    advance(&mut fixture, hardfork_615_time()); // get around issue #615
    fixture.generate_block();

    // Before HF, test inability to set taker fees.
    let mut uop = AssetUpdateOperation {
        issuer: smartissuer.id,
        asset_to_update: smartbit,
        new_options: fixture.asset(smartbit).unwrap().options.clone(),
        ..AssetUpdateOperation::default()
    };
    let new_taker_fee_percent = uop.new_options.market_fee_percent / 2;
    uop.new_options.extensions.value.taker_fee_percent = Some(new_taker_fee_percent);
    uop.fee = fee_for(&fixture, &mut uop);
    fixture.trx.operations = vec![Operation::AssetUpdate(uop.clone())];
    require_throw!(push_trx(&mut fixture, Some(&smartissuer.private_key.clone())));
    check!(taker_fee(&fixture, smartbit).is_none());

    // Advance to activate the hard fork.
    advance(&mut fixture, hardfork_bsip_81_time());
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    // The default value is still not set.
    check!(taker_fee(&fixture, smartbit).is_none());

    // An invalid taker fee is rejected.
    uop.new_options.extensions.value.taker_fee_percent = Some((HUNDRED_PERCENT + 1) as u16);
    uop.fee = fee_for(&fixture, &mut uop);
    fixture.trx.operations = vec![Operation::AssetUpdate(uop.clone())];
    require_throw!(push_trx(&mut fixture, Some(&smartissuer.private_key.clone())));

    // New values can be set.
    uop.new_options.extensions.value.taker_fee_percent = Some(new_taker_fee_percent);
    uop.fee = fee_for(&fixture, &mut uop);
    fixture.trx.operations = vec![Operation::AssetUpdate(uop)];
    push_trx(&mut fixture, Some(&smartissuer.private_key.clone())).unwrap();
    check_eq!(taker_fee(&fixture, smartbit), Some(new_taker_fee_percent));
}

/// `simple_maker_taker_fee_tests/default_taker_fees`.
#[test]
fn default_taker_fees() {
    let mut fixture = fixture_for("default_taker_fees", "simple_maker_taker_fee_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, alice, bob, charlie, smartissuer);
    let _ = (&bob, &charlie);

    let alice1coin_market_fee_percent = 1 * ONE_PERCENT as u16;
    let alice1coin = create_uia_with_fees(
        &mut fixture,
        "ALICE1COIN",
        alice.id,
        2,
        alice1coin_market_fee_percent,
        None,
    );
    let alice2coin_market_fee_percent = 2 * ONE_PERCENT as u16;
    let alice2coin = create_uia_with_fees(
        &mut fixture,
        "ALICE2COIN",
        alice.id,
        2,
        alice2coin_market_fee_percent,
        None,
    );
    let bob1coin_market_fee_percent = 3 * ONE_PERCENT as u16;
    let bob1coin = create_uia_with_fees(
        &mut fixture,
        "BOB1COIN",
        alice.id,
        2,
        bob1coin_market_fee_percent,
        None,
    );
    let bob2coin_market_fee_percent = 4 * ONE_PERCENT as u16;
    let bob2coin = create_uia_with_fees(
        &mut fixture,
        "BOB2COIN",
        alice.id,
        2,
        bob2coin_market_fee_percent,
        None,
    );
    let charlie1coin_market_fee_percent = 4 * ONE_PERCENT as u16;
    let charlie1coin = create_uia_with_fees(
        &mut fixture,
        "CHARLIE1COIN",
        alice.id,
        2,
        charlie1coin_market_fee_percent,
        None,
    );
    let charlie2coin_market_fee_percent = 5 * ONE_PERCENT as u16;
    let charlie2coin = create_uia_with_fees(
        &mut fixture,
        "CHARLIE2COIN",
        alice.id,
        2,
        charlie2coin_market_fee_percent,
        None,
    );
    let bitsmart1coin_market_fee_percent = 7 * ONE_PERCENT as u16;
    let bitsmart1 = fixture
        .create_bitasset(
            "SMARTBIT1",
            smartissuer.id,
            bitsmart1coin_market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            protocol::asset::asset::ShareType::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let bitsmart2coin_market_fee_percent = 8 * ONE_PERCENT as u16;
    let bitsmart2 = fixture
        .create_bitasset(
            "SMARTBIT2",
            smartissuer.id,
            bitsmart2coin_market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            protocol::asset::asset::ShareType::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    fixture.generate_block();

    let assets = [
        (alice1coin, alice1coin_market_fee_percent),
        (alice2coin, alice2coin_market_fee_percent),
        (bob1coin, bob1coin_market_fee_percent),
        (bob2coin, bob2coin_market_fee_percent),
        (charlie1coin, charlie1coin_market_fee_percent),
        (charlie2coin, charlie2coin_market_fee_percent),
        (bitsmart1, bitsmart1coin_market_fee_percent),
        (bitsmart2, bitsmart2coin_market_fee_percent),
    ];

    // Before HF, the market/maker fees are set and the taker fees are not.
    for (asset, expected) in assets {
        check_eq!(fixture.asset(asset).unwrap().options.market_fee_percent, expected);
        check!(taker_fee(&fixture, asset).is_none());
    }

    // Advance to activate the hard fork.
    advance(&mut fixture, hardfork_bsip_81_time());
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    // After HF, the maker fees are unchanged and the taker fees are still not
    // set.
    for (asset, expected) in assets {
        check_eq!(fixture.asset(asset).unwrap().options.market_fee_percent, expected);
        check!(taker_fee(&fixture, asset).is_none());
    }
}

/// The common start of the UIA match-and-fill cases: two UIAs with the given
/// precisions and market fees, the actors, and the BSIP-81 hard fork.
struct UiaMarket {
    fixture: DatabaseFixture,
    jill: Actor,
    izzy: Actor,
    alice: Actor,
    bob: Actor,
    jillcoin: AssetId,
    izzycoin: AssetId,
    jill_precision: i64,
    izzy_precision: i64,
}

fn start_uia_match(
    test_name: &str,
    jill_precision: i64,
    jill_market_fee_percent: u16,
    izzy_precision: i64,
    izzy_market_fee_percent: u16,
) -> UiaMarket {
    let mut fixture = fixture_for(test_name, "simple_maker_taker_fee_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, jill, izzy, alice, bob);

    let jillcoin = create_uia_with_fees(
        &mut fixture,
        "JCOIN",
        jill.id,
        2,
        jill_market_fee_percent,
        None,
    );
    let izzycoin = create_uia_with_fees(
        &mut fixture,
        "ICOIN",
        izzy.id,
        3,
        izzy_market_fee_percent,
        None,
    );

    fixture.generate_block();
    advance(&mut fixture, hardfork_bsip_81_time());
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    UiaMarket {
        fixture,
        jill,
        izzy,
        alice,
        bob,
        jillcoin,
        izzycoin,
        jill_precision,
        izzy_precision,
    }
}

/// One UIA-vs-UIA match: Alice sells `alice_amount` for `alice_recv`, Bob
/// matches. Checks the balances and the issuers' accumulated fees.
#[allow(clippy::too_many_arguments)]
fn uia_match(
    fixture: &mut DatabaseFixture,
    alice: &Actor,
    bob: &Actor,
    jillcoin: AssetId,
    izzycoin: AssetId,
    alice_amount: Asset,
    alice_recv: Asset,
    bob_amount: Asset,
    bob_recv: Asset,
    jill_taker_percent: u16,
    izzy_maker_percent: u16,
) {
    fixture
        .issue_uia(alice.id, alice_amount.clone())
        .unwrap();
    check_eq!(balance(fixture, alice.id, jillcoin), alice_amount.amount.get());
    fixture.issue_uia(bob.id, bob_amount.clone()).unwrap();
    check_eq!(balance(fixture, bob.id, izzycoin), bob_amount.amount.get());

    let (alice_order_id, alice_sell_fee) = place_order(
        fixture,
        alice.id,
        &alice.private_key.clone(),
        alice_amount.clone(),
        alice_recv,
    );
    check!(order_exists(fixture, alice_order_id));

    let (bob_order_id, bob_sell_fee) = place_order(
        fixture,
        bob.id,
        &bob.private_key.clone(),
        bob_amount.clone(),
        bob_recv,
    );

    // Both orders are filled.
    check!(!order_exists(fixture, alice_order_id));
    check!(!order_exists(fixture, bob_order_id));

    // The maker (Alice) receives IZZYCOIN and pays the IZZY maker fee.
    let expected_izzy_fee =
        bob_amount.amount.get() * i64::from(izzy_maker_percent) / HUNDRED_PERCENT;
    check_eq!(
        balance(fixture, alice.id, izzycoin),
        bob_amount.amount.get() - alice_sell_fee.amount.get() - expected_izzy_fee
    );
    check_eq!(balance(fixture, alice.id, jillcoin), 0);

    // The taker (Bob) receives JILLCOIN and pays the JILL taker fee.
    let expected_jill_fee =
        alice_amount.amount.get() * i64::from(jill_taker_percent) / HUNDRED_PERCENT;
    check_eq!(
        balance(fixture, bob.id, jillcoin),
        alice_amount.amount.get() - bob_sell_fee.amount.get() - expected_jill_fee
    );
    check_eq!(balance(fixture, bob.id, izzycoin), 0);

    check_eq!(accumulated_fees(fixture, izzycoin), expected_izzy_fee);
    check_eq!(accumulated_fees(fixture, jillcoin), expected_jill_fee);
}

/// `simple_maker_taker_fee_tests/simple_match_and_fill_with_different_fees_uia_1`.
#[test]
fn simple_match_and_fill_with_different_fees_uia_1() {
    let jill_market_fee_percent = 2 * ONE_PERCENT as u16;
    let izzy_market_fee_percent = 5 * ONE_PERCENT as u16;
    let UiaMarket {
        mut fixture,
        jill,
        izzy,
        alice,
        bob,
        jillcoin,
        izzycoin,
        jill_precision,
        izzy_precision,
    } = start_uia_match("simple_match_and_fill_with_different_fees_uia_1", 100, jill_market_fee_percent, 1000, izzy_market_fee_percent);

    let jill_taker_fee_percent = jill_market_fee_percent / 2;
    let izzy_taker_fee_percent = izzy_market_fee_percent / 2;

    update_asset_options(
        &mut fixture,
        jillcoin,
        jill.id,
        &jill.private_key.clone(),
        Some(jill_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, jillcoin), Some(jill_taker_fee_percent));
    update_asset_options(
        &mut fixture,
        izzycoin,
        izzy.id,
        &izzy.private_key.clone(),
        Some(izzy_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, izzycoin), Some(izzy_taker_fee_percent));

    let alice_amount = amount(&fixture, jillcoin, 10 * jill_precision);
    let alice_recv = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_amount = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_recv = amount(&fixture, jillcoin, 10 * jill_precision);
    uia_match(
        &mut fixture,
        &alice,
        &bob,
        jillcoin,
        izzycoin,
        alice_amount,
        alice_recv,
        bob_amount,
        bob_recv,
        jill_taker_fee_percent,
        izzy_market_fee_percent,
    );
}

/// `simple_maker_taker_fee_tests/simple_match_and_fill_with_different_fees_uia_2`:
/// both maker fees are 0.
#[test]
fn simple_match_and_fill_with_different_fees_uia_2() {
    let UiaMarket {
        mut fixture,
        jill,
        izzy,
        alice,
        bob,
        jillcoin,
        izzycoin,
        jill_precision,
        izzy_precision,
    } = start_uia_match("simple_match_and_fill_with_different_fees_uia_2", 100, 0, 1000, 0);

    let jill_market_fee_percent = 0u16;
    let izzy_market_fee_percent = 0u16;
    let jill_taker_fee_percent = 1 * ONE_PERCENT as u16;
    let izzy_taker_fee_percent = 3 * ONE_PERCENT as u16;

    update_asset_options(
        &mut fixture,
        jillcoin,
        jill.id,
        &jill.private_key.clone(),
        Some(jill_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, jillcoin), Some(jill_taker_fee_percent));
    update_asset_options(
        &mut fixture,
        izzycoin,
        izzy.id,
        &izzy.private_key.clone(),
        Some(izzy_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, izzycoin), Some(izzy_taker_fee_percent));

    let alice_amount = amount(&fixture, jillcoin, 10 * jill_precision);
    let alice_recv = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_amount = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_recv = amount(&fixture, jillcoin, 10 * jill_precision);
    uia_match(
        &mut fixture,
        &alice,
        &bob,
        jillcoin,
        izzycoin,
        alice_amount,
        alice_recv,
        bob_amount,
        bob_recv,
        jill_taker_fee_percent,
        izzy_market_fee_percent,
    );
}

/// `simple_maker_taker_fee_tests/simple_match_and_fill_with_different_fees_uia_3`:
/// both taker fees are 0.
#[test]
fn simple_match_and_fill_with_different_fees_uia_3() {
    let jill_market_fee_percent = 2 * ONE_PERCENT as u16;
    let izzy_market_fee_percent = 5 * ONE_PERCENT as u16;
    let UiaMarket {
        mut fixture,
        jill,
        izzy,
        alice,
        bob,
        jillcoin,
        izzycoin,
        jill_precision,
        izzy_precision,
    } = start_uia_match("simple_match_and_fill_with_different_fees_uia_3", 100, jill_market_fee_percent, 1000, izzy_market_fee_percent);

    let jill_taker_fee_percent = 0u16;
    let izzy_taker_fee_percent = 0u16;

    update_asset_options(
        &mut fixture,
        jillcoin,
        jill.id,
        &jill.private_key.clone(),
        Some(jill_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, jillcoin), Some(jill_taker_fee_percent));
    update_asset_options(
        &mut fixture,
        izzycoin,
        izzy.id,
        &izzy.private_key.clone(),
        Some(izzy_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, izzycoin), Some(izzy_taker_fee_percent));

    let alice_amount = amount(&fixture, jillcoin, 10 * jill_precision);
    let alice_recv = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_amount = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_recv = amount(&fixture, jillcoin, 10 * jill_precision);
    uia_match(
        &mut fixture,
        &alice,
        &bob,
        jillcoin,
        izzycoin,
        alice_amount,
        alice_recv,
        bob_amount,
        bob_recv,
        jill_taker_fee_percent,
        izzy_market_fee_percent,
    );
}

/// `simple_maker_taker_fee_tests/simple_match_and_fill_with_different_fees_uia_4`:
/// the taker fee defaults to the maker fee.
#[test]
fn simple_match_and_fill_with_different_fees_uia_4() {
    let jill_market_fee_percent = 2 * ONE_PERCENT as u16;
    let izzy_market_fee_percent = 5 * ONE_PERCENT as u16;
    let UiaMarket {
        mut fixture,
        alice,
        bob,
        jillcoin,
        izzycoin,
        jill_precision,
        izzy_precision,
        ..
    } = start_uia_match("simple_match_and_fill_with_different_fees_uia_4", 100, jill_market_fee_percent, 1000, izzy_market_fee_percent);

    // The taker fees are not explicitly set: they default to the maker fees.
    let jill_taker_fee_percent = jill_market_fee_percent;
    let izzy_maker_fee_percent = izzy_market_fee_percent;
    check!(taker_fee(&fixture, jillcoin).is_none());
    check!(taker_fee(&fixture, izzycoin).is_none());

    let alice_amount = amount(&fixture, jillcoin, 10 * jill_precision);
    let alice_recv = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_amount = amount(&fixture, izzycoin, 300 * izzy_precision);
    let bob_recv = amount(&fixture, jillcoin, 10 * jill_precision);
    uia_match(
        &mut fixture,
        &alice,
        &bob,
        jillcoin,
        izzycoin,
        alice_amount,
        alice_recv,
        bob_amount,
        bob_recv,
        jill_taker_fee_percent,
        izzy_maker_fee_percent,
    );
}

/// The common start of the smart-asset match cases: a `SMARTBIT` bitasset fed
/// by `feedproducer`, with the actors and the JCOIN UIA.
struct SmartMarket {
    fixture: DatabaseFixture,
    jill: Actor,
    izzy: Actor,
    alice: Actor,
    bob: Actor,
    charlie: Actor,
    smartissuer: Actor,
    feedproducer: Actor,
    smartbit: AssetId,
    smartbit_precision: i64,
}

fn start_smart_match(
    test_name: &str,
    smartbit_market_fee_percent: u16,
    smartbit_precision: u8,
) -> SmartMarket {
    let mut fixture = fixture_for(test_name, "simple_maker_taker_fee_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, jill, izzy, alice, bob, charlie);
    actors!(fixture, smartissuer, feedproducer);

    create_uia_with_fees(&mut fixture, "JCOIN", jill.id, 2, 2 * ONE_PERCENT as u16, None);

    let smartbit = fixture
        .create_bitasset(
            "SMARTBIT",
            smartissuer.id,
            smartbit_market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            smartbit_precision,
            AssetId::default(),
            protocol::asset::asset::ShareType::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    fixture.generate_block();
    let core_id = AssetId::default();
    update_feed_producers(&mut fixture, smartbit, &[feedproducer.id]);

    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.settlement_price =
        &amount(&fixture, smartbit, 100) / &amount(&fixture, core_id, 100);
    publish_feed(&mut fixture, smartbit, feedproducer.id, &current_feed, None);
    check_eq!(
        fixture
            .asset(smartbit)
            .unwrap()
            .bitasset_data(&fixture.db)
            .unwrap()
            .current_feed
            .settlement_price,
        current_feed.settlement_price
    );

    advance(&mut fixture, hardfork_bsip_81_time());
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    SmartMarket {
        fixture,
        jill,
        izzy,
        alice,
        bob,
        charlie,
        smartissuer,
        feedproducer,
        smartbit,
        smartbit_precision: smartbit_precision as i64,
    }
}

/// `simple_maker_taker_fee_tests/simple_match_and_fill_with_different_fees_smart_asset`.
#[test]
fn simple_match_and_fill_with_different_fees_smart_asset() {
    let smartbit_market_fee_percent = 2 * ONE_PERCENT as u16;
    let SmartMarket {
        mut fixture,
        jill,
        alice,
        bob,
        smartissuer,
        feedproducer,
        smartbit,
        smartbit_precision,
        ..
    } = start_smart_match(
        "simple_match_and_fill_with_different_fees_smart_asset",
        smartbit_market_fee_percent,
        4,
    );
    let jillcoin = fixture.get_asset("JCOIN").unwrap();
    let jill_precision = 100i64;

    let jill_market_fee_percent = 2 * ONE_PERCENT as u16;
    let jill_taker_fee_percent = jill_market_fee_percent / 2;
    let smartbit_maker_fee_percent = 1 * ONE_PERCENT as u16;
    let smartbit_taker_fee_percent = 3 * ONE_PERCENT as u16;

    update_asset_options(
        &mut fixture,
        jillcoin,
        jill.id,
        &jill.private_key.clone(),
        Some(jill_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, jillcoin), Some(jill_taker_fee_percent));

    update_asset_options(
        &mut fixture,
        smartbit,
        smartissuer.id,
        &smartissuer.private_key.clone(),
        Some(smartbit_taker_fee_percent),
        Some(smartbit_maker_fee_percent),
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, smartbit), Some(smartbit_taker_fee_percent));
    check_eq!(
        fixture.asset(smartbit).unwrap().options.market_fee_percent,
        smartbit_maker_fee_percent
    );

    fixture
        .issue_uia(alice.id, amount(&fixture, jillcoin, 10 * jill_precision))
        .unwrap();
    check_eq!(balance(&fixture, alice.id, jillcoin), 10 * jill_precision);

    fixture
        .transfer(AccountId::default(), bob.id, core(10000000))
        .unwrap();
    // Publish a recent feed.
    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.settlement_price =
        &amount(&fixture, smartbit, 100) / &amount(&fixture, AssetId::default(), 100);
    publish_feed(&mut fixture, smartbit, feedproducer.id, &feed, None);
    borrow_asset!(fixture,
        bob.id,
        amount(&fixture, smartbit, 300 * smartbit_precision),
        core(2 * 300 * smartbit_precision),
    )
    .unwrap();
    check_eq!(balance(&fixture, bob.id, smartbit), 300 * smartbit_precision);

    let (alice_order_id, alice_sell_fee) = place_order!(fixture,
        alice.id,
        &alice.private_key.clone(),
        amount(&fixture, jillcoin, 10 * jill_precision),
        amount(&fixture, smartbit, 300 * smartbit_precision),
    );
    check!(order_exists(&fixture, alice_order_id));
    let (bob_order_id, bob_sell_fee) = place_order!(fixture,
        bob.id,
        &bob.private_key.clone(),
        amount(&fixture, smartbit, 300 * smartbit_precision),
        amount(&fixture, jillcoin, 10 * jill_precision),
    );
    check!(!order_exists(&fixture, alice_order_id));
    check!(!order_exists(&fixture, bob_order_id));

    // The maker (Alice) receives SMARTBIT and pays its maker fee.
    let expected_smartbit_fee =
        300 * smartbit_precision * i64::from(smartbit_maker_fee_percent) / HUNDRED_PERCENT;
    check_eq!(
        balance(&fixture, alice.id, smartbit),
        300 * smartbit_precision - alice_sell_fee.amount.get() - expected_smartbit_fee
    );
    check_eq!(balance(&fixture, alice.id, jillcoin), 0);

    // The taker (Bob) receives JILLCOIN and pays its taker fee.
    let expected_jill_fee =
        10 * jill_precision * i64::from(jill_taker_fee_percent) / HUNDRED_PERCENT;
    check_eq!(
        balance(&fixture, bob.id, jillcoin),
        10 * jill_precision - bob_sell_fee.amount.get() - expected_jill_fee
    );
    check_eq!(balance(&fixture, bob.id, smartbit), 0);

    check_eq!(accumulated_fees(&fixture, smartbit), expected_smartbit_fee);
    check_eq!(accumulated_fees(&fixture, jillcoin), expected_jill_fee);
}

/// `simple_maker_taker_fee_tests/partial_maker_partial_taker_fills_1`.
#[test]
fn partial_maker_partial_taker_fills_1() {
    let smartbit_market_fee_percent = 2 * ONE_PERCENT as u16;
    let SmartMarket {
        mut fixture,
        jill,
        alice,
        bob,
        charlie,
        smartissuer,
        feedproducer,
        smartbit,
        smartbit_precision,
        ..
    } = start_smart_match(
        "partial_maker_partial_taker_fills_1",
        smartbit_market_fee_percent,
        4,
    );
    let jillcoin = fixture.get_asset("JCOIN").unwrap();
    let jill_precision = 100i64;

    let jill_market_fee_percent = 2 * ONE_PERCENT as u16;
    let jill_taker_fee_percent = jill_market_fee_percent / 2;
    let smartbit_maker_fee_percent = 1 * ONE_PERCENT as u16;
    let smartbit_taker_fee_percent = 3 * ONE_PERCENT as u16;

    update_asset_options(
        &mut fixture,
        jillcoin,
        jill.id,
        &jill.private_key.clone(),
        Some(jill_taker_fee_percent),
        None,
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, jillcoin), Some(jill_taker_fee_percent));
    update_asset_options(
        &mut fixture,
        smartbit,
        smartissuer.id,
        &smartissuer.private_key.clone(),
        Some(smartbit_taker_fee_percent),
        Some(smartbit_maker_fee_percent),
    )
    .unwrap();
    check_eq!(taker_fee(&fixture, smartbit), Some(smartbit_taker_fee_percent));
    check_eq!(
        fixture.asset(smartbit).unwrap().options.market_fee_percent,
        smartbit_maker_fee_percent
    );

    fixture
        .issue_uia(alice.id, amount(&fixture, jillcoin, 10 * jill_precision))
        .unwrap();
    check_eq!(balance(&fixture, alice.id, jillcoin), 10 * jill_precision);

    fixture
        .transfer(AccountId::default(), bob.id, core(2 * 1000 * smartbit_precision))
        .unwrap();
    let mut feed = protocol::asset::asset::PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.settlement_price =
        &amount(&fixture, smartbit, 100) / &amount(&fixture, AssetId::default(), 100);
    publish_feed(&mut fixture, smartbit, feedproducer.id, &feed, None);
    borrow_asset!(fixture,
        bob.id,
        amount(&fixture, smartbit, 600 * smartbit_precision),
        core(2 * 600 * smartbit_precision),
    )
    .unwrap();
    check_eq!(balance(&fixture, bob.id, smartbit), 600 * smartbit_precision);

    // Order 1: Alice sells 10 JCOIN for 300 SMARTBIT.
    let (order_1_id, alice_sell_fee) = place_order!(fixture,
        alice.id,
        &alice.private_key.clone(),
        amount(&fixture, jillcoin, 10 * jill_precision),
        amount(&fixture, smartbit, 300 * smartbit_precision),
    );
    check!(order_exists(&fixture, order_1_id));

    // Order 2: Bob sells 600 SMARTBIT for 20 JCOIN.
    let (order_2_id, order_2_sell_fee) = place_order!(fixture,
        bob.id,
        &bob.private_key.clone(),
        amount(&fixture, smartbit, 600 * smartbit_precision),
        amount(&fixture, jillcoin, 20 * jill_precision),
    );

    // Order 1 is filled; order 2 is partially filled and remains.
    check!(!order_exists(&fixture, order_1_id));
    check!(order_exists(&fixture, order_2_id));

    let expected_smartbit_fee =
        300 * smartbit_precision * i64::from(smartbit_maker_fee_percent) / HUNDRED_PERCENT;
    let expected_alice_balance_after_order_2 =
        300 * smartbit_precision - alice_sell_fee.amount.get() - expected_smartbit_fee;
    check_eq!(balance(&fixture, alice.id, smartbit), expected_alice_balance_after_order_2);
    check_eq!(balance(&fixture, alice.id, jillcoin), 0);

    let expected_jill_fee =
        10 * jill_precision * i64::from(jill_taker_fee_percent) / HUNDRED_PERCENT;
    let expected_bob_balance_after_order_2 =
        10 * jill_precision - order_2_sell_fee.amount.get() - expected_jill_fee;
    check_eq!(balance(&fixture, bob.id, jillcoin), expected_bob_balance_after_order_2);
    check_eq!(balance(&fixture, bob.id, smartbit), 0);

    let expected_smartbit_fee_after_order_2 = expected_smartbit_fee;
    let expected_jill_fee_after_order_2 = expected_jill_fee;
    check_eq!(accumulated_fees(&fixture, smartbit), expected_smartbit_fee_after_order_2);
    check_eq!(accumulated_fees(&fixture, jillcoin), expected_jill_fee_after_order_2);

    // Order 3 matches the remainder of order 2.
    fixture.trx_clear();
    fixture
        .issue_uia(charlie.id, amount(&fixture, jillcoin, 5 * jill_precision))
        .unwrap();
    check_eq!(balance(&fixture, charlie.id, jillcoin), 5 * jill_precision);

    let (order_3_id, charlie_sell_fee) = place_order!(fixture,
        charlie.id,
        &charlie.private_key.clone(),
        amount(&fixture, jillcoin, 5 * jill_precision),
        amount(&fixture, smartbit, 150 * smartbit_precision),
    );
    check!(!order_exists(&fixture, order_3_id));
    check!(order_exists(&fixture, order_2_id));

    // Charlie is the taker; he receives SMARTBIT and pays its taker fee.
    let expected_smartbit_fee =
        150 * smartbit_precision * i64::from(smartbit_taker_fee_percent) / HUNDRED_PERCENT;
    let expected_charlie_balance_after_order_3 =
        150 * smartbit_precision - charlie_sell_fee.amount.get() - expected_smartbit_fee;
    check_eq!(balance(&fixture, charlie.id, smartbit), expected_charlie_balance_after_order_3);
    check_eq!(balance(&fixture, charlie.id, jillcoin), 0);

    // Bob is the maker; he receives JILLCOIN and pays its maker fee.
    let expected_jill_order_3_fee =
        5 * jill_precision * i64::from(jill_market_fee_percent) / HUNDRED_PERCENT;
    let expected_bob_balance_after_order_3 =
        expected_bob_balance_after_order_2 + 5 * jill_precision - expected_jill_order_3_fee;
    check_eq!(balance(&fixture, bob.id, jillcoin), expected_bob_balance_after_order_3);
    check_eq!(balance(&fixture, bob.id, smartbit), 0);

    check_eq!(
        accumulated_fees(&fixture, smartbit),
        expected_smartbit_fee_after_order_2 + expected_smartbit_fee
    );
    check_eq!(
        accumulated_fees(&fixture, jillcoin),
        expected_jill_fee_after_order_2 + expected_jill_order_3_fee
    );
}

/// `simple_maker_taker_fee_tests/partial_maker_partial_taker_fills_2`: the
/// taker fees are not set (they default to the maker fees), and orders 1 and 2
/// are placed before the hard fork.
#[test]
fn partial_maker_partial_taker_fills_2() {
    let mut fixture = fixture_for("partial_maker_partial_taker_fills_2", "simple_maker_taker_fee_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, jill, izzy, alice, bob, charlie);
    actors!(fixture, smartissuer, feedproducer);
    let _ = (&izzy, &charlie);

    let jill_market_fee_percent = 2 * ONE_PERCENT as u16;
    let jill_precision = 100i64;
    let jillcoin = create_uia_with_fees(&mut fixture, "JCOIN", jill.id, 2, jill_market_fee_percent, None);

    let smartbit_market_fee_percent = 2 * ONE_PERCENT as u16;
    let smartbit_precision = 10000i64;
    let smartbit = fixture
        .create_bitasset(
            "SMARTBIT",
            smartissuer.id,
            smartbit_market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            4,
            AssetId::default(),
            protocol::asset::asset::ShareType::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    let jill_maker_fee_percent = jill_market_fee_percent;
    let jill_taker_fee_percent = jill_market_fee_percent;
    let smartbit_maker_fee_percent = smartbit_market_fee_percent;
    let smartbit_taker_fee_percent = smartbit_market_fee_percent;

    fixture.generate_block();
    let core_id = AssetId::default();
    update_feed_producers(&mut fixture, smartbit, &[feedproducer.id]);
    let mut current_feed = protocol::asset::asset::PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.settlement_price =
        &amount(&fixture, smartbit, 100) / &amount(&fixture, core_id, 100);
    publish_feed(&mut fixture, smartbit, feedproducer.id, &current_feed, None);
    check_eq!(
        fixture
            .asset(smartbit)
            .unwrap()
            .bitasset_data(&fixture.db)
            .unwrap()
            .current_feed
            .settlement_price,
        current_feed.settlement_price
    );

    fixture
        .issue_uia(alice.id, amount(&fixture, jillcoin, 10 * jill_precision))
        .unwrap();
    check_eq!(balance(&fixture, alice.id, jillcoin), 10 * jill_precision);

    fixture.transfer(AccountId::default(), bob.id, core(2 * 1000 * smartbit_precision)).unwrap();
    borrow_asset!(fixture,
        bob.id,
        amount(&fixture, smartbit, 600 * smartbit_precision),
        core(2 * 600 * smartbit_precision),
    )
    .unwrap();
    check_eq!(balance(&fixture, bob.id, smartbit), 600 * smartbit_precision);

    // Order 1: Alice sells 10 JCOIN for 300 SMARTBIT.
    let (order_1_id, alice_sell_fee) = place_order!(fixture,
        alice.id,
        &alice.private_key.clone(),
        amount(&fixture, jillcoin, 10 * jill_precision),
        amount(&fixture, smartbit, 300 * smartbit_precision),
    );
    check!(order_exists(&fixture, order_1_id));

    // Order 2: Bob sells 600 SMARTBIT for 20 JCOIN.
    let (order_2_id, order_2_sell_fee) = place_order!(fixture,
        bob.id,
        &bob.private_key.clone(),
        amount(&fixture, smartbit, 600 * smartbit_precision),
        amount(&fixture, jillcoin, 20 * jill_precision),
    );

    check!(!order_exists(&fixture, order_1_id));
    check!(order_exists(&fixture, order_2_id));

    let expected_smartbit_fee =
        300 * smartbit_precision * i64::from(smartbit_maker_fee_percent) / HUNDRED_PERCENT;
    let expected_alice_balance_after_order_2 =
        300 * smartbit_precision - alice_sell_fee.amount.get() - expected_smartbit_fee;
    check_eq!(balance(&fixture, alice.id, smartbit), expected_alice_balance_after_order_2);
    check_eq!(balance(&fixture, alice.id, jillcoin), 0);

    let expected_jill_fee =
        10 * jill_precision * i64::from(jill_taker_fee_percent) / HUNDRED_PERCENT;
    let expected_bob_balance_after_order_2 =
        10 * jill_precision - order_2_sell_fee.amount.get() - expected_jill_fee;
    check_eq!(balance(&fixture, bob.id, jillcoin), expected_bob_balance_after_order_2);
    check_eq!(balance(&fixture, bob.id, smartbit), 0);

    let expected_smartbit_fee_after_order_2 = expected_smartbit_fee;
    let expected_jill_fee_after_order_2 = expected_jill_fee;
    check_eq!(accumulated_fees(&fixture, smartbit), expected_smartbit_fee_after_order_2);
    check_eq!(accumulated_fees(&fixture, jillcoin), expected_jill_fee_after_order_2);

    // After HF: the taker fees are still not set, and the maker fees are
    // unchanged.
    advance(&mut fixture, hardfork_bsip_81_time());
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();
    check!(taker_fee(&fixture, jillcoin).is_none());
    check_eq!(fixture.asset(jillcoin).unwrap().options.market_fee_percent, jill_maker_fee_percent);
    check!(taker_fee(&fixture, smartbit).is_none());
    check_eq!(fixture.asset(smartbit).unwrap().options.market_fee_percent, smartbit_maker_fee_percent);

    // Order 3 matches the remainder of order 2.
    fixture.trx_clear();
    fixture
        .issue_uia(charlie.id, amount(&fixture, jillcoin, 5 * jill_precision))
        .unwrap();
    check_eq!(balance(&fixture, charlie.id, jillcoin), 5 * jill_precision);

    let (order_3_id, charlie_sell_fee) = place_order!(fixture,
        charlie.id,
        &charlie.private_key.clone(),
        amount(&fixture, jillcoin, 5 * jill_precision),
        amount(&fixture, smartbit, 150 * smartbit_precision),
    );
    check!(!order_exists(&fixture, order_3_id));
    check!(order_exists(&fixture, order_2_id));

    let expected_smartbit_fee =
        150 * smartbit_precision * i64::from(smartbit_taker_fee_percent) / HUNDRED_PERCENT;
    let expected_charlie_balance_after_order_3 =
        150 * smartbit_precision - charlie_sell_fee.amount.get() - expected_smartbit_fee;
    check_eq!(balance(&fixture, charlie.id, smartbit), expected_charlie_balance_after_order_3);
    check_eq!(balance(&fixture, charlie.id, jillcoin), 0);

    let expected_jill_order_3_fee =
        5 * jill_precision * i64::from(jill_maker_fee_percent) / HUNDRED_PERCENT;
    let expected_bob_balance_after_order_3 =
        expected_bob_balance_after_order_2 + 5 * jill_precision - expected_jill_order_3_fee;
    check_eq!(balance(&fixture, bob.id, jillcoin), expected_bob_balance_after_order_3);
    check_eq!(balance(&fixture, bob.id, smartbit), 0);

    check_eq!(
        accumulated_fees(&fixture, smartbit),
        expected_smartbit_fee_after_order_2 + expected_smartbit_fee
    );
    check_eq!(
        accumulated_fees(&fixture, jillcoin),
        expected_jill_fee_after_order_2 + expected_jill_order_3_fee
    );
}
