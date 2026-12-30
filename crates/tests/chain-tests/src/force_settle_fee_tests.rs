//! Port of `tests/tests/force_settle_fee_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE(force_settle_tests,
//! force_settle_database_fixture)`, whose fixture only adds `create_smart_asset`
//! (the port's [`crate::helpers::create_smart_asset`]). The tests exercise the
//! BSIP87 force-settlement fee and the collateral-denominated accumulated
//! fees.
//!
//! `force_settle_fee_invalid_claims_test` is the C++ `INVOKE` of
//! `force_settle_fee_1_test` followed by more checks: the shared body is
//! [`pass_force_settle_fee_1`], run on the same fixture instance.
//!
//! Error texts are matched against the port: the C++ `amount_to_claim.amount >
//! 0` is the protocol crate's `amount_to_claim must be positive`, and `is not
//! backed by asset` is `Asset is not backed by the claimed asset`.

use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
use chain_core::hardfork::{
    hardfork_615_time, hardfork_core_bsip_87_74_collatfee_time,
};
use chain_core::prelude::AbstractObject;
use parity_vectors::database_fixture::{AdditionalAssetOptions, DatabaseFixture, SKIP_ALL};
use parity_vectors::{
    actors, check, check_eq, get_actor, require_exception_with_text,
};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::asset::asset_ops::AssetClaimFeesOperation;
use protocol::core::base::{OperationResult, TimePointSec};
use protocol::core::operations::{Operation, OpWrapper};
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::types::config::{HUNDRED_PERCENT, TEMP_ACCOUNT};
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::{
    borrow, call_order, cover, create_smart_asset, first_new_object, force_settle,
    get_market_fee_reward, make_bitasset_update_op, make_smart_asset_op, publish_feed,
    settle_order, update_feed_producers,
};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `db.head_block_time() + seconds`.
fn later(fixture: &DatabaseFixture, seconds: u32) -> TimePointSec {
    TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds)
}

fn hours(count: u32) -> u32 {
    count * 3600
}

/// `bitusd.dynamic_asset_data_id(db)`.
fn dynamic_data(fixture: &DatabaseFixture, asset_id: AssetId) -> AssetDynamicDataObject {
    fixture
        .asset(asset_id)
        .unwrap()
        .dynamic_data(&fixture.db)
        .unwrap()
        .clone()
}

/// `bitusd.bitasset_data(db)`.
fn bitasset_data(fixture: &DatabaseFixture, asset_id: AssetId) -> AssetBitassetDataObject {
    fixture
        .asset(asset_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone()
}

/// The `asset_claim_fees_operation` of a bitasset issuer claiming its
/// collateral-denominated fees.
fn claim_fees_op(issuer: AccountId, from: AssetId, amount: Asset) -> AssetClaimFeesOperation {
    let mut op = AssetClaimFeesOperation {
        issuer,
        amount_to_claim: amount,
        ..AssetClaimFeesOperation::default()
    };
    op.extensions.value.claim_from_asset_id = Some(from);
    op
}

/// A proposal that wraps `op`, with the C++ test's review period and buffer.
fn make_proposal(fixture: &DatabaseFixture, op: Operation) -> ProposalCreateOperation {
    let mut cop = ProposalCreateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        review_period_seconds: Some(86400),
        expiration_time: later(fixture, 86400 + 3600),
        ..ProposalCreateOperation::default()
    };
    cop.proposed_ops.push(OpWrapper { op });
    cop
}

/// Push a proposal, approve it with `approver`, and advance to its expiration
/// so that the proposed operation runs.
fn push_and_approve_proposal(
    fixture: &mut DatabaseFixture,
    op: Operation,
    approver: AccountId,
) {
    let cop = make_proposal(fixture, op);
    let expiration = cop.expiration_time;
    fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
    let processed = fixture
        .push_transaction()
        .unwrap_or_else(|error| panic!("proposal create: {error}"));
    let pid = protocol::types::ids::ProposalId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(
            processed.operation_results[0].clone(),
        )
        .unwrap(),
    )
    .unwrap();
    fixture.trx_clear();

    let mut pup = ProposalUpdateOperation {
        fee_paying_account: approver,
        proposal: pid,
        ..ProposalUpdateOperation::default()
    };
    pup.active_approvals_to_add.insert(approver);
    fixture.trx.operations = vec![Operation::ProposalUpdate(pup)];
    fixture.set_expiration();
    fixture
        .push_transaction()
        .unwrap_or_else(|error| panic!("proposal update: {error}"));
    fixture.trx_clear();

    fixture
        .generate_blocks_until(expiration, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
}

/// The body of `force_settle_fee_1_test`, shared with
/// `force_settle_fee_invalid_claims_test` (the C++ `INVOKE`).
fn pass_force_settle_fee_1(mut fixture: &mut DatabaseFixture) {
    // Get around Graphene issue #615 feed expiration bug
    fixture
        .generate_blocks_until(hardfork_615_time(), true, SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // Advance to when the force-settlement fee activates
    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    actors!(fixture, assetowner, feedproducer, paul, michael, rachel);

    // Fund actors
    let initial_balance_core = 10_000_000i64;
    for actor in [assetowner.id, feedproducer.id, michael.id, paul.id] {
        fixture.fund(actor, core(initial_balance_core)).unwrap();
    }

    // 1. Create assets
    let usd_fso_percent = 5 * 100u16; // 5% Force-settlement offset fee %
    let usd_fsf_percent = 3 * 100u16; // 3% Force-settlement fee % (BSIP87)
    create_smart_asset(
        fixture,
        "USDBIT",
        assetowner.id,
        usd_fso_percent,
        Some(usd_fsf_percent),
    )
    .unwrap();

    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let core_id = AssetId::default();
    let bitusd_unit = Asset::scaled_precision(bitusd.precision).unwrap().get();

    // 2. Publish a feed for the smart asset
    update_feed_producers(fixture, bitusd_id, &[feedproducer.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    // 20 satoshi bitUSD for 1 satoshi Core
    current_feed.settlement_price = Price::new(bitusd.amount(20), core(1));
    publish_feed(fixture, bitusd_id, feedproducer.id, &current_feed, None);

    // 3. Michael borrows 0.06 bitUSD
    let michael_initial_usd = 6i64;
    let michael_initial_core = 8i64;
    let call_michael = borrow(
        fixture,
        michael.id,
        bitusd.amount(michael_initial_usd),
        core(michael_initial_core),
    )
    .unwrap();
    let call_michael_id = call_michael.get_id();

    check_eq!(
        fixture.get_balance(michael.id, bitusd_id),
        michael_initial_usd
    );
    check_eq!(
        fixture.get_balance(michael.id, core_id),
        initial_balance_core - michael_initial_core
    );

    // 4. Paul borrows 1000 bitUSD
    let paul_initial_usd = 1000 * bitusd_unit;
    let paul_initial_core = paul_initial_usd * 2 / 20;
    let call_paul = borrow(
        fixture,
        paul.id,
        bitusd.amount(paul_initial_usd),
        core(paul_initial_core),
    )
    .unwrap();
    let call_paul_id = call_paul.get_id();
    check_eq!(fixture.get_balance(paul.id, bitusd_id), paul_initial_usd);
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 5. Paul transfers 200 bitUSD to Rachel
    let rachel_initial_usd = 200 * bitusd_unit;
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_initial_usd, bitusd_id))
        .unwrap();

    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), rachel_initial_usd);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 6. Rachel force settles 20 bitUSD
    let rachel_settle_amount = 20 * bitusd_unit;
    let result = force_settle(fixture, rachel.id, bitusd.amount(rachel_settle_amount)).unwrap();
    let rachel_settle_id = protocol::types::ids::ForceSettlementId::from_object_id(
        first_new_object(&result),
    )
    .unwrap();
    check_eq!(
        settle_order(fixture, rachel_settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        rachel_settle_amount
    );

    check_eq!(
        fixture.get_balance(rachel.id, bitusd_id),
        rachel_initial_usd - rachel_settle_amount
    );
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(fixture, call_paul_id).unwrap().debt,
        paul_initial_usd
    );
    check_eq!(
        call_order(fixture, call_paul_id).unwrap().collateral,
        paul_initial_core
    );
    check_eq!(
        fixture.get_balance(michael.id, bitusd_id),
        michael_initial_usd
    );
    check_eq!(
        fixture.get_balance(michael.id, core_id),
        initial_balance_core - michael_initial_core
    );
    check_eq!(
        call_order(fixture, call_michael_id).unwrap().debt,
        michael_initial_usd
    );
    check_eq!(
        call_order(fixture, call_michael_id).unwrap().collateral,
        michael_initial_core
    );

    // Advance time and update the price feed
    let target = later(fixture, hours(20));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(fixture, bitusd_id, feedproducer.id, &current_feed, None);

    // Advance time to trigger the conclusion of the force settlement
    let target = later(fixture, hours(6));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();

    // Rachel's settlement completed and is gone
    check!(settle_order(fixture, rachel_settle_id).is_none());

    // Rachel redeemed 20 USD and gets the collateral minus both fees.
    let rachel_settle_core = rachel_settle_amount * 1 / 20;
    let rachel_fso_fee_core = rachel_settle_core * i64::from(usd_fso_percent) / HUNDRED_PERCENT;
    let rachel_fso_remainder_core = rachel_settle_core - rachel_fso_fee_core;
    let rachel_fsf_fee_core: i64 =
        rachel_fso_remainder_core * i64::from(usd_fsf_percent) / HUNDRED_PERCENT;
    let expected_rachel_core = rachel_settle_core - rachel_fso_fee_core - rachel_fsf_fee_core;
    check_eq!(
        fixture.get_balance(rachel.id, bitusd_id),
        rachel_initial_usd - rachel_settle_amount
    );
    check_eq!(fixture.get_balance(rachel.id, core_id), expected_rachel_core);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(fixture, call_paul_id).unwrap().debt,
        paul_initial_usd - rachel_settle_amount
    );
    check_eq!(
        call_order(fixture, call_paul_id).unwrap().collateral,
        paul_initial_core - rachel_fso_remainder_core
    );
    check_eq!(
        fixture.get_balance(michael.id, bitusd_id),
        michael_initial_usd
    );
    check_eq!(
        fixture.get_balance(michael.id, core_id),
        initial_balance_core - michael_initial_core
    );
    check_eq!(
        call_order(fixture, call_michael_id).unwrap().debt,
        michael_initial_usd
    );
    check_eq!(
        call_order(fixture, call_michael_id).unwrap().collateral,
        michael_initial_core
    );
    check_eq!(
        dynamic_data(fixture, bitusd_id).current_supply,
        paul_initial_usd + michael_initial_usd - rachel_settle_amount
    );
    check_eq!(get_market_fee_reward(fixture, assetowner.id, bitusd_id), 0);
    check_eq!(dynamic_data(fixture, bitusd_id).accumulated_fees, 0);
    check_eq!(
        dynamic_data(fixture, bitusd_id).accumulated_collateral_fees,
        rachel_fsf_fee_core
    );
}

#[test]
fn force_settle_fee_1_test() {
    let mut fixture = fixture_for("force_settle_fee_1_test", "force_settle_tests");
    pass_force_settle_fee_1(&mut fixture);
}

/// The C++ `force_settle_fee_2_test`: many force settlements with and without
/// the BSIP87 fee, accumulated collateral fees and the backing-asset change
/// prohibitions.
#[test]
fn force_settle_fee_2_test() {
    let mut fixture = fixture_for("force_settle_fee_2_test", "force_settle_tests");

    // Get around Graphene issue #615 feed expiration bug
    fixture
        .generate_blocks_until(hardfork_615_time(), true, SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(
        fixture, assetowner, feedproducer, paul, rachel, michael, yanna, vikram
    );

    let initial_balance_core = 10_000_000i64;
    for actor in [assetowner.id, feedproducer.id, michael.id, paul.id] {
        fixture.fund(actor, core(initial_balance_core)).unwrap();
    }

    // 1. Create assets
    let usd_fso_percent = 5 * 100u16;
    let usd_fsf_percent_0 = 0u16;

    // Attempt and fail to create the smart asset with a force-settlement fee
    // % before HARDFORK_CORE_BSIP87_TIME
    fixture.trx_clear();
    require_exception_with_text!(
        create_smart_asset(
            &mut fixture,
            "USDBIT",
            assetowner.id,
            usd_fso_percent,
            Some(usd_fsf_percent_0)
        ),
        "cannot be set before Hardfork BSIP87"
    );

    // Create the smart asset without a force-settlement fee %
    fixture.trx_clear();
    create_smart_asset(&mut fixture, "USDBIT", assetowner.id, usd_fso_percent, None).unwrap();

    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let core_id = AssetId::default();
    let core_unit = Asset::scaled_precision(fixture.asset(core_id).unwrap().precision)
        .unwrap()
        .get();
    let bitusd_unit = Asset::scaled_precision(bitusd.precision).unwrap().get();

    // 2. Publish a feed for the smart asset
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(20));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    // 3. Paul borrows 100 bitUSD
    let paul_initial_usd = 100 * bitusd_unit;
    let paul_initial_core = paul_initial_usd * 2 * 20;
    let call_paul = borrow(
        &mut fixture,
        paul.id,
        bitusd.amount(paul_initial_usd),
        core(paul_initial_core),
    )
    .unwrap();
    let call_paul_id = call_paul.get_id();
    check_eq!(fixture.get_balance(paul.id, bitusd_id), paul_initial_usd);
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 4. Paul gives Rachel 20 bitUSD and retains 80 bitUSD
    let rachel_initial_usd = 20 * bitusd_unit;
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_initial_usd, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), rachel_initial_usd);
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 5. Rachel force-settles 2 bitUSD from Paul's debt position
    let rachel_settle_amount = 2 * bitusd_unit;
    let result = force_settle(&mut fixture, rachel.id, bitusd.amount(rachel_settle_amount)).unwrap();
    let rachel_settle_id =
        protocol::types::ids::ForceSettlementId::from_object_id(first_new_object(&result)).unwrap();
    check_eq!(
        settle_order(&fixture, rachel_settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        rachel_settle_amount
    );

    // Advance time to complete the force settlement and update the feed
    let target = later(&fixture, hours(26));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    fixture.trx_clear();

    check!(settle_order(&fixture, rachel_settle_id).is_none());

    let rachel_settle_core = rachel_settle_amount * 20;
    let rachel_fso_fee_core = rachel_settle_core * i64::from(usd_fso_percent) / HUNDRED_PERCENT;
    let rachel_fso_remainder_core = rachel_settle_core - rachel_fso_fee_core;
    let rachel_fsf_fee_core = rachel_fso_remainder_core * 0 / HUNDRED_PERCENT;
    let expected_rachel_core = rachel_settle_core - rachel_fso_fee_core - rachel_fsf_fee_core;
    check_eq!(
        fixture.get_balance(rachel.id, bitusd_id),
        rachel_initial_usd - rachel_settle_amount
    );
    check_eq!(fixture.get_balance(rachel.id, core_id), expected_rachel_core);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().debt,
        paul_initial_usd - rachel_settle_amount
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().collateral,
        paul_initial_core - rachel_fso_remainder_core
    );

    // 6. Asset owner attempts to claim the collateral fees; claiming is not
    // yet active.
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees, 0);
    fixture.trx_clear();
    let claim_op = claim_fees_op(assetowner.id, bitusd_id, core(5 * core_unit));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op.clone()));
    require_exception_with_text!(
        fixture.push_transaction(),
        "Collateral-denominated fees are not yet active"
    );

    // Early proposals to claim should also fail
    let cop = make_proposal(&fixture, Operation::AssetClaimFees(claim_op));
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::ProposalCreate(cop));
    require_exception_with_text!(
        fixture.push_transaction(),
        "Collateral-denominated fees are not yet active"
    );

    // 7. Activate HARDFORK_CORE_BSIP87_TIME
    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    fixture.trx_clear();

    // 8. Paul gives Michael 30 bitUSD and retains 50 bitUSD
    let michael_initial_usd = 30 * bitusd_unit;
    fixture
        .transfer(paul.id, michael.id, Asset::new(michael_initial_usd, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(michael.id, bitusd_id), michael_initial_usd);
    check_eq!(fixture.get_balance(michael.id, core_id), initial_balance_core);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd - michael_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 9. Michael force-settles 5 bitUSD from Paul's debt position
    let michael_settle_amount = 5 * bitusd_unit;
    let result = force_settle(&mut fixture, michael.id, bitusd.amount(michael_settle_amount)).unwrap();
    let michael_settle_id =
        protocol::types::ids::ForceSettlementId::from_object_id(first_new_object(&result)).unwrap();
    check_eq!(
        settle_order(&fixture, michael_settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        michael_settle_amount
    );

    let target = later(&fixture, hours(26));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    check!(settle_order(&fixture, michael_settle_id).is_none());

    let michael_settle_core = michael_settle_amount * 20;
    let michael_fso_fee_core = michael_settle_core * i64::from(usd_fso_percent) / HUNDRED_PERCENT;
    let michael_fso_remainder_core = michael_settle_core - michael_fso_fee_core;
    let michael_fsf_fee_core = michael_fso_remainder_core * i64::from(usd_fsf_percent_0)
        / HUNDRED_PERCENT;
    let expected_michael_core = michael_settle_core - michael_fso_fee_core - michael_fsf_fee_core;
    check_eq!(
        fixture.get_balance(michael.id, bitusd_id),
        michael_initial_usd - michael_settle_amount
    );
    check_eq!(
        fixture.get_balance(michael.id, core_id),
        initial_balance_core + expected_michael_core
    );
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd - michael_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().debt,
        paul_initial_usd - rachel_settle_amount - michael_settle_amount
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().collateral,
        paul_initial_core - rachel_fso_remainder_core - michael_fso_remainder_core
    );

    // The force settlement fee % is still not set, and no fees accumulated
    check!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent
            .is_none()
    );
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees, 0);

    // 10. Asset owner sets the force-fee percentage to 3%
    let usd_fsf_percent_3 = 3 * 100u16;
    let mut uop = make_bitasset_update_op(&fixture, bitusd_id, |options| {
        options.extensions.value.force_settle_fee_percent = Some(usd_fsf_percent_3);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop.clone()));
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    check_eq!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent,
        Some(usd_fsf_percent_3)
    );

    // 11. Paul gives Yanna 40 bitUSD and retains 10 bitUSD
    let yanna_initial_usd = 40 * bitusd_unit;
    fixture
        .transfer(paul.id, yanna.id, Asset::new(yanna_initial_usd, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(yanna.id, bitusd_id), yanna_initial_usd);
    check_eq!(fixture.get_balance(yanna.id, core_id), 0);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd - michael_initial_usd - yanna_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 12. Yanna force-settles 10 bitUSD from Paul's debt position
    let yanna_settle_amount = 10 * bitusd_unit;
    let result = force_settle(&mut fixture, yanna.id, bitusd.amount(yanna_settle_amount)).unwrap();
    let yanna_settle_id =
        protocol::types::ids::ForceSettlementId::from_object_id(first_new_object(&result)).unwrap();
    check_eq!(
        settle_order(&fixture, yanna_settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        yanna_settle_amount
    );

    let target = later(&fixture, hours(26));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    check!(settle_order(&fixture, yanna_settle_id).is_none());

    let yanna_settle_core = yanna_settle_amount * 20;
    let yanna_fso_fee_core = yanna_settle_core * i64::from(usd_fso_percent) / HUNDRED_PERCENT;
    let yanna_fso_remainder_core = yanna_settle_core - yanna_fso_fee_core;
    let yanna_fsf_fee_core =
        yanna_fso_remainder_core * i64::from(usd_fsf_percent_3) / HUNDRED_PERCENT;
    let expected_yanna_core = yanna_settle_core - yanna_fso_fee_core - yanna_fsf_fee_core;
    check_eq!(
        fixture.get_balance(yanna.id, bitusd_id),
        yanna_initial_usd - yanna_settle_amount
    );
    check_eq!(fixture.get_balance(yanna.id, core_id), expected_yanna_core);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd - michael_initial_usd - yanna_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().debt,
        paul_initial_usd - rachel_settle_amount - michael_settle_amount - yanna_settle_amount
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().collateral,
        paul_initial_core
            - rachel_fso_remainder_core
            - michael_fso_remainder_core
            - yanna_fso_remainder_core
    );
    check!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent
            .is_some()
    );
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    check_eq!(
        dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees,
        yanna_fsf_fee_core
    );

    // 13. Asset owner updates the force-settlement fee to 4%
    let usd_fsf_percent_4 = 4 * 100u16;
    uop = make_bitasset_update_op(&fixture, bitusd_id, |options| {
        options.extensions.value.force_settle_fee_percent = Some(usd_fsf_percent_4);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    check_eq!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent,
        Some(usd_fsf_percent_4)
    );

    // 14. Paul gives Vikram 10 bitUSD and retains 0 bitUSD
    let vikram_initial_usd = 10 * bitusd_unit;
    fixture
        .transfer(paul.id, vikram.id, Asset::new(vikram_initial_usd, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(vikram.id, bitusd_id), vikram_initial_usd);
    check_eq!(fixture.get_balance(vikram.id, core_id), 0);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd
            - rachel_initial_usd
            - michael_initial_usd
            - yanna_initial_usd
            - vikram_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 15. Vikram force-settles 10 bitUSD from Paul's debt position
    let vikram_settle_amount = 10 * bitusd_unit;
    let result = force_settle(&mut fixture, vikram.id, bitusd.amount(vikram_settle_amount)).unwrap();
    let vikram_settle_id =
        protocol::types::ids::ForceSettlementId::from_object_id(first_new_object(&result)).unwrap();
    check_eq!(
        settle_order(&fixture, vikram_settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        vikram_settle_amount
    );

    let target = later(&fixture, hours(26));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    check!(settle_order(&fixture, vikram_settle_id).is_none());

    let vikram_settle_core = vikram_settle_amount * 20;
    let vikram_fso_fee_core = vikram_settle_core * i64::from(usd_fso_percent) / HUNDRED_PERCENT;
    let vikram_fso_remainder_core = vikram_settle_core - vikram_fso_fee_core;
    let vikram_fsf_fee_core =
        vikram_fso_remainder_core * i64::from(usd_fsf_percent_4) / HUNDRED_PERCENT;
    let expected_vikram_core = vikram_settle_core - vikram_fso_fee_core - vikram_fsf_fee_core;
    check_eq!(
        fixture.get_balance(vikram.id, bitusd_id),
        vikram_initial_usd - vikram_settle_amount
    );
    check_eq!(fixture.get_balance(vikram.id, core_id), expected_vikram_core);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd
            - rachel_initial_usd
            - michael_initial_usd
            - yanna_initial_usd
            - vikram_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().debt,
        paul_initial_usd
            - rachel_settle_amount
            - michael_settle_amount
            - yanna_settle_amount
            - vikram_settle_amount
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().collateral,
        paul_initial_core
            - rachel_fso_remainder_core
            - michael_fso_remainder_core
            - yanna_fso_remainder_core
            - vikram_fso_remainder_core
    );
    check!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent
            .is_some()
    );
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    let expected_accumulation_fsf_core_amount = yanna_fsf_fee_core + vikram_fsf_fee_core;
    check_eq!(
        dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees,
        expected_accumulation_fsf_core_amount
    );

    // 16. Asset owner attempts and fails to change the backing of the smart
    // asset because of its outstanding supply
    fixture.trx_clear();
    actors!(fixture, jill);
    fixture.trx_clear();
    let jillcoin_id = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default())),
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    // Attempt to change the backing of the smart asset to the new UIA
    fixture.trx_clear();
    let change_backing_asset_op = make_bitasset_update_op(&fixture, bitusd_id, |options| {
        options.short_backing_asset = jillcoin_id;
    });
    fixture
        .trx
        .operations
        .push(Operation::AssetUpdateBitasset(change_backing_asset_op.clone()));
    require_exception_with_text!(fixture.push_transaction(), "there is already a current supply");

    // 17. All current holdings of bitUSD are removed
    let rachel_balance = fixture.get_balance(rachel.id, bitusd_id);
    fixture
        .transfer(rachel.id, paul.id, Asset::new(rachel_balance, bitusd_id))
        .unwrap();
    let michael_balance = fixture.get_balance(michael.id, bitusd_id);
    fixture
        .transfer(michael.id, paul.id, Asset::new(michael_balance, bitusd_id))
        .unwrap();
    let yanna_balance = fixture.get_balance(yanna.id, bitusd_id);
    fixture
        .transfer(yanna.id, paul.id, Asset::new(yanna_balance, bitusd_id))
        .unwrap();

    // Vikram has no bitUSD to transfer
    check_eq!(fixture.get_balance(vikram.id, bitusd_id), 0);

    // Paul closes his debt to the blockchain
    let call_paul = call_order(&fixture, call_paul_id).unwrap();
    cover(
        &mut fixture,
        paul.id,
        bitusd.amount(call_paul.debt),
        core(call_paul.collateral),
    );

    // Check the bitUSD holdings of the actors
    for actor in [
        assetowner.id,
        paul.id,
        rachel.id,
        michael.id,
        yanna.id,
        vikram.id,
    ] {
        check_eq!(fixture.get_balance(actor, bitusd_id), 0);
    }

    // 18. Asset owner attempts and fails to change the backing because of
    // unclaimed collateral fees
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    check_eq!(
        dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees,
        expected_accumulation_fsf_core_amount
    );

    fixture.trx_clear();
    fixture
        .trx
        .operations
        .push(Operation::AssetUpdateBitasset(change_backing_asset_op.clone()));
    require_exception_with_text!(
        fixture.push_transaction(),
        "Must claim collateral-denominated fees"
    );

    // 19. Asset owner claims all of the unclaimed collateral fees
    fixture.trx_clear();
    let claim_op = claim_fees_op(
        assetowner.id,
        bitusd_id,
        core(expected_accumulation_fsf_core_amount),
    );
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op));
    fixture.push_transaction().unwrap();

    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees, 0);

    // 20. Asset owner attempts and succeeds in changing the backing
    check_eq!(
        bitasset_data(&fixture, bitusd_id).options.short_backing_asset,
        core_id
    );
    fixture.trx_clear();
    fixture
        .trx
        .operations
        .push(Operation::AssetUpdateBitasset(change_backing_asset_op));
    fixture.push_transaction().unwrap();

    check_eq!(
        bitasset_data(&fixture, bitusd_id).options.short_backing_asset,
        jillcoin_id
    );
}

/// The C++ `force_settle_fee_invalid_claims_test`: `INVOKE` of
/// `force_settle_fee_1_test`, then invalid claims of the accumulated
/// collateral fees.
#[test]
fn force_settle_fee_invalid_claims_test() {
    let mut fixture = fixture_for(
        "force_settle_fee_invalid_claims_test",
        "force_settle_tests",
    );
    pass_force_settle_fee_1(&mut fixture);

    get_actor!(fixture, assetowner);

    let core_id = AssetId::default();
    let core_unit = Asset::scaled_precision(fixture.asset(core_id).unwrap().precision)
        .unwrap()
        .get();
    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    let rachel_fsf_fee_core = dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees;
    check!(rachel_fsf_fee_core > 0);

    // Attempt to claim negative fees
    fixture.trx_clear();
    let mut claim_op = claim_fees_op(assetowner.id, bitusd_id, core(-5 * core_unit));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op.clone()));
    require_exception_with_text!(
        fixture.push_transaction(),
        "amount_to_claim must be positive"
    );

    // Attempt to claim 0 fees
    fixture.trx_clear();
    claim_op = claim_fees_op(assetowner.id, bitusd_id, core(0));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.set_expiration();
    require_exception_with_text!(
        fixture.push_transaction(),
        "amount_to_claim must be positive"
    );

    // Attempt to claim excessive claim fee
    fixture.trx_clear();
    claim_op = claim_fees_op(assetowner.id, bitusd_id, core(rachel_fsf_fee_core + 1));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op));
    require_exception_with_text!(
        fixture.push_transaction(),
        "Attempt to claim more backing-asset fees"
    );

    // Attempt to claim with an invalid asset type
    fixture.trx_clear();
    actors!(fixture, jill);
    let jillcoin_id = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default())),
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    fixture.trx_clear();
    claim_op = claim_fees_op(
        assetowner.id,
        bitusd_id,
        Asset::new(rachel_fsf_fee_core, jillcoin_id),
    );
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op));
    require_exception_with_text!(fixture.push_transaction(), "is not backed by");

    // Attempt to claim part of all that can be claimed
    let partial_claim_core = 1i64;
    let expected_remainder_core = rachel_fsf_fee_core - partial_claim_core;
    check!(expected_remainder_core > 0);
    fixture.trx_clear();
    claim_op = claim_fees_op(assetowner.id, bitusd_id, core(partial_claim_core));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op));
    fixture.set_expiration();
    fixture.push_transaction().unwrap();
    check_eq!(
        dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees,
        expected_remainder_core
    );

    // Attempt to claim all that can be claimed
    fixture.generate_block();
    fixture.trx_clear();
    claim_op = claim_fees_op(assetowner.id, bitusd_id, core(expected_remainder_core));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op));
    fixture.push_transaction().unwrap();
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees, 0);
}

/// The C++ `force_settle_fee_extreme_1_test`: a 100% force-settlement fee.
#[test]
fn force_settle_fee_extreme_1_test() {
    let mut fixture = fixture_for("force_settle_fee_extreme_1_test", "force_settle_tests");

    // Advance to when the force-settlement fee activates
    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    actors!(fixture, assetowner, feedproducer, paul, rachel);

    let initial_balance_core = 10_000_000i64;
    for actor in [assetowner.id, feedproducer.id, paul.id] {
        fixture.fund(actor, core(initial_balance_core)).unwrap();
    }

    // 1. Create assets
    let usd_fso_percent = 5 * 100u16;
    let usd_fsf_percent = 100 * 100u16; // 100% Force-settlement fee % (BSIP87)
    create_smart_asset(
        &mut fixture,
        "USDBIT",
        assetowner.id,
        usd_fso_percent,
        Some(usd_fsf_percent),
    )
    .unwrap();

    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let bitusd = fixture.asset(bitusd_id).unwrap().clone();
    let bitusd_unit = Asset::scaled_precision(bitusd.precision).unwrap().get();
    let core_id = AssetId::default();

    // 2. Publish a feed for the smart asset
    update_feed_producers(&mut fixture, bitusd_id, &[feedproducer.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(bitusd.amount(1), core(20));
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);

    // 3. Paul borrows 100 bitUSD
    let paul_initial_usd = 100 * bitusd_unit;
    let paul_initial_core = paul_initial_usd * 2 * 20;
    let call_paul = borrow(
        &mut fixture,
        paul.id,
        bitusd.amount(paul_initial_usd),
        core(paul_initial_core),
    )
    .unwrap();
    let call_paul_id = call_paul.get_id();
    check_eq!(fixture.get_balance(paul.id, bitusd_id), paul_initial_usd);
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 4. Paul gives Rachel 20 bitUSD and retains 80 bitUSD
    let rachel_initial_usd = 20 * bitusd_unit;
    fixture
        .transfer(paul.id, rachel.id, Asset::new(rachel_initial_usd, bitusd_id))
        .unwrap();
    check_eq!(fixture.get_balance(rachel.id, bitusd_id), rachel_initial_usd);
    check_eq!(fixture.get_balance(rachel.id, core_id), 0);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );

    // 5. Rachel force-settles 2 bitUSD from Paul's debt position
    let rachel_settle_amount = 2 * bitusd_unit;
    let result = force_settle(&mut fixture, rachel.id, bitusd.amount(rachel_settle_amount)).unwrap();
    let rachel_settle_id =
        protocol::types::ids::ForceSettlementId::from_object_id(first_new_object(&result)).unwrap();
    check_eq!(
        settle_order(&fixture, rachel_settle_id)
            .unwrap()
            .balance
            .amount
            .get(),
        rachel_settle_amount
    );

    let target = later(&fixture, hours(26));
    fixture
        .generate_blocks_until(target, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    fixture.trx_clear();
    publish_feed(&mut fixture, bitusd_id, feedproducer.id, &current_feed, None);
    fixture.trx_clear();

    check!(settle_order(&fixture, rachel_settle_id).is_none());

    let rachel_fso_remainder_core = 3800i64;
    let rachel_fsf_fee_core = 3800i64;
    let expected_rachel_core = 0i64;
    check_eq!(
        fixture.get_balance(rachel.id, bitusd_id),
        rachel_initial_usd - rachel_settle_amount
    );
    check_eq!(fixture.get_balance(rachel.id, core_id), expected_rachel_core);
    check_eq!(
        fixture.get_balance(paul.id, bitusd_id),
        paul_initial_usd - rachel_initial_usd
    );
    check_eq!(
        fixture.get_balance(paul.id, core_id),
        initial_balance_core - paul_initial_core
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().debt,
        paul_initial_usd - rachel_settle_amount
    );
    check_eq!(
        call_order(&fixture, call_paul_id).unwrap().collateral,
        paul_initial_core - rachel_fso_remainder_core
    );
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_fees, 0);
    check_eq!(
        dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees,
        rachel_fsf_fee_core
    );
}

/// The C++ `prevention_before_hardfork_test`: creating, updating and claiming
/// with a force-settlement fee before the hardfork fails, and succeeds after.
#[test]
fn prevention_before_hardfork_test() {
    let mut fixture = fixture_for("prevention_before_hardfork_test", "force_settle_tests");

    // Get around Graphene issue #615 feed expiration bug
    fixture
        .generate_blocks_until(hardfork_615_time(), true, SKIP_ALL)
        .unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, assetowner);

    let initial_balance_core = 10_000_000i64;
    fixture.fund(assetowner.id, core(initial_balance_core)).unwrap();

    check!(fixture.head_block_time() < hardfork_core_bsip_87_74_collatfee_time());

    let usd_fso_percent = 5 * 100u16;
    let usd_fsf_percent_0 = 0u16;

    // 1. Fails to create the smart coin with a force-settlement fee %
    fixture.trx_clear();
    require_exception_with_text!(
        create_smart_asset(
            &mut fixture,
            "USDBIT",
            assetowner.id,
            usd_fso_percent,
            Some(usd_fsf_percent_0)
        ),
        "cannot be set before Hardfork BSIP87"
    );

    // 2. Fails to create it in a proposal
    {
        let create_op = make_smart_asset_op(
            &mut fixture,
            "USDBIT",
            assetowner.id,
            usd_fso_percent,
            Some(usd_fsf_percent_0),
        );
        let cop = make_proposal(&fixture, Operation::AssetCreate(create_op));
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::ProposalCreate(cop));
        require_exception_with_text!(
            fixture.push_transaction(),
            "cannot be set before Hardfork BSIP87"
        );
    }

    // 3. Succeeds to create it without a force-settlement fee %
    fixture.trx_clear();
    create_smart_asset(&mut fixture, "USDBIT", assetowner.id, usd_fso_percent, None).unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let bitusd_id = fixture.get_asset("USDBIT").unwrap();
    let core_id = AssetId::default();

    // 4. Fails to update the smart coin with a force-settlement fee %
    let usd_fsf_percent_3 = 3 * 100u16;
    let mut uop = make_bitasset_update_op(&fixture, bitusd_id, |options| {
        options.extensions.value.force_settle_fee_percent = Some(usd_fsf_percent_3);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop.clone()));
    fixture.set_fees();
    require_exception_with_text!(
        fixture.push_transaction(),
        "cannot be set before Hardfork BSIP87"
    );

    check!(
        bitasset_data(&fixture, bitusd_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent
            .is_none()
    );

    // 5. Fails to update it with a force-settlement fee % in a proposal
    {
        let cop = make_proposal(&fixture, Operation::AssetUpdateBitasset(uop));
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::ProposalCreate(cop));
        require_exception_with_text!(
            fixture.push_transaction(),
            "cannot be set before Hardfork BSIP87"
        );
        check!(
            bitasset_data(&fixture, bitusd_id)
                .options
                .extensions
                .value
                .force_settle_fee_percent
                .is_none()
        );
    }

    // 6. Fails to claim collateral-denominated fees
    check_eq!(dynamic_data(&fixture, bitusd_id).accumulated_collateral_fees, 0);
    fixture.trx_clear();
    let claim_op = claim_fees_op(assetowner.id, bitusd_id, core(5));
    fixture.trx.operations.push(Operation::AssetClaimFees(claim_op.clone()));
    require_exception_with_text!(
        fixture.push_transaction(),
        "Collateral-denominated fees are not yet active"
    );

    // 7. Fails to claim them in a proposal
    {
        let cop = make_proposal(&fixture, Operation::AssetClaimFees(claim_op));
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::ProposalCreate(cop));
        require_exception_with_text!(
            fixture.push_transaction(),
            "Collateral-denominated fees are not yet active"
        );
    }

    // 8. Activate HARDFORK_CORE_BSIP87_TIME
    check!(fixture.head_block_time() < hardfork_core_bsip_87_74_collatfee_time());
    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    // 9. Succeeds to create CNYBIT with a force-settlement fee %
    let fsf_percent_1 = 1 * 100u16;
    let fsf_percent_5 = 5 * 100u16;
    fixture.trx_clear();
    let bitcny_id = create_smart_asset(
        &mut fixture,
        "CNYBIT",
        assetowner.id,
        usd_fso_percent,
        Some(fsf_percent_1),
    )
    .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    check_eq!(
        bitasset_data(&fixture, bitcny_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent,
        Some(fsf_percent_1)
    );

    // 10. Succeeds to create RUBBIT with a force-settlement fee % in a
    // proposal
    let bitrub_id = {
        let create_op = make_smart_asset_op(
            &mut fixture,
            "RUBBIT",
            assetowner.id,
            usd_fso_percent,
            Some(fsf_percent_1),
        );
        push_and_approve_proposal(&mut fixture, Operation::AssetCreate(create_op), assetowner.id);
        fixture.get_asset("RUBBIT").unwrap()
    };
    check_eq!(
        bitasset_data(&fixture, bitrub_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent,
        Some(fsf_percent_1)
    );

    // 11. Succeeds to update CNYBIT with a force-settlement fee %
    uop = make_bitasset_update_op(&fixture, bitcny_id, |options| {
        options.extensions.value.force_settle_fee_percent = Some(fsf_percent_5);
    });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(uop));
    fixture.set_fees();
    fixture.push_transaction().unwrap();
    check_eq!(
        bitasset_data(&fixture, bitcny_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent,
        Some(fsf_percent_5)
    );

    // 12. Succeeds to update RUBBIT with a force-settlement fee % in a
    // proposal
    {
        let uop = make_bitasset_update_op(&fixture, bitrub_id, |options| {
            options.extensions.value.force_settle_fee_percent = Some(fsf_percent_5);
        });
        push_and_approve_proposal(
            &mut fixture,
            Operation::AssetUpdateBitasset(uop),
            assetowner.id,
        );
    }
    check_eq!(
        bitasset_data(&fixture, bitrub_id)
            .options
            .extensions
            .value
            .force_settle_fee_percent,
        Some(fsf_percent_5)
    );
}
