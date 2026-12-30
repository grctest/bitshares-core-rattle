//! Port of `tests/tests/bitasset_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( bitasset_tests, database_fixture )`.
//! It exercises the market-issued asset (bitasset) options, price feeds and
//! the `asset_update_bitasset` evaluator, so the port uses [`DatabaseFixture`]
//! and the asset/feed helpers of [`crate::helpers`].
//!
//! `hf_890_test_hf1270` and `hf_890_test_hf2481` invoke `hf_890_test` with
//! `INVOKE` after setting the fixture's `hf1270` / `hf2481` flag; the port
//! factors the body into [`pass_hf_890`] and takes the flags from
//! `fixture.options`, which the wrapper tests set before calling it.
//!
//! In `change_backing_asset_prohibitions`, the C++ expects the `FC_ASSERT`
//! text `amount_to_claim.amount > 0`; the port's protocol crate words the
//! same assertion as `amount_to_claim must be positive`, which is what the
//! port matches.
//!
//! `reset_backing_asset_switching_to_witness_fed` is commented out in the C++
//! file (it is a known-failing case of another issue), so it has no port.

use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
use parity_vectors::{
    actors, check, check_eq, fail, require_eq, require_exception_with_text,
};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::asset::asset_ops::{
    AssetClaimFeesOperation, AssetUpdateBitassetOperation, AssetUpdateOperation,
};
use protocol::core::base::OperationResult;
use protocol::core::operations::{Operation, OpWrapper};
use protocol::core::proposal::ProposalCreateOperation;
use protocol::types::config::{COMMITTEE_ACCOUNT, WITNESS_ACCOUNT};
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::IssuerPermissions;

use chain_core::asset::{AssetBitassetDataIndex, AssetDynamicDataObject};
use chain_core::asset_evaluator::AssetUpdateBitassetEvaluator;
use chain_core::database::{ChainError, Database};
use chain_core::db_init::{OperationEvaluator, TransactionEvaluationState};
use chain_core::governance::WitnessObject;
use chain_core::hardfork::{
    hardfork_615_time, hardfork_bsip_77_time, hardfork_core_1270_time,
    hardfork_core_2481_time, hardfork_core_343_time, hardfork_core_868_890_time,
    hardfork_core_922_931_time, hardfork_core_bsip_87_74_collatfee_time,
};
use chain_core::market::LimitOrderObject;
use platform_crypto::ecc::PrivateKey;

use crate::helpers::{
    borrow, create_bitasset_cpp_defaults, create_bitasset_default, create_sell_order,
    create_uia, publish_feed, publish_feed_prices, update_feed_producers,
};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// The C++ file's local `change_backing_asset`: point a bitasset at another
/// backing asset with an `asset_update_bitasset` operation.
fn change_backing_asset(
    fixture: &mut DatabaseFixture,
    signing_key: &PrivateKey,
    asset_id_to_update: AssetId,
    new_backing_asset_id: AssetId,
) {
    let issuer = fixture.asset(asset_id_to_update).unwrap().issuer;
    let mut new_options = fixture
        .asset(asset_id_to_update)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .options
        .clone();
    new_options.short_backing_asset = new_backing_asset_id;
    let op = AssetUpdateBitassetOperation {
        asset_to_update: asset_id_to_update,
        issuer,
        new_options,
        ..AssetUpdateBitassetOperation::default()
    };
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
    fixture.sign(signing_key);
    fixture
        .push_transaction()
        .unwrap_or_else(|error| panic!("change_backing_asset: {error}"));
    fixture.generate_block();
    fixture.trx_clear();
}

/// The C++ file's local `change_asset_options`: update an asset's options,
/// optionally changing its issuer and its witness-fed flag.
fn change_asset_options(
    fixture: &mut DatabaseFixture,
    new_issuer: Option<AccountId>,
    signing_key: &PrivateKey,
    asset_id: AssetId,
    witness_fed: bool,
) {
    let object = fixture.asset(asset_id).unwrap().clone();
    let mut op = AssetUpdateOperation {
        asset_to_update: asset_id,
        issuer: object.issuer,
        new_options: object.options.clone(),
        ..AssetUpdateOperation::default()
    };
    op.new_issuer = new_issuer;
    if witness_fed {
        op.new_options.flags |= IssuerPermissions::WITNESS_FED_ASSET;
        op.new_options.flags &= !IssuerPermissions::COMMITTEE_FED_ASSET;
    } else {
        op.new_options.flags &= !IssuerPermissions::WITNESS_FED_ASSET;
    }
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::AssetUpdate(op));
    fixture.sign(signing_key);
    fixture.push_transaction().unwrap();
    fixture.generate_block();
    fixture.trx_clear();
}

/// The C++ file's local `create_bitasset_backed`: create `COIN<index+1>TEST`
/// and change its backing asset.
fn create_bitasset_backed(
    fixture: &mut DatabaseFixture,
    index: i32,
    backing: AssetId,
    signing_key: &PrivateKey,
) -> AssetId {
    let name = format!("COIN{}TEST", index + 1);
    let asset_id = create_bitasset_cpp_defaults(fixture, &name);
    change_backing_asset(fixture, signing_key, asset_id, backing);
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture.trx.set_expiration(next_maintenance);
    asset_id
}

/// The active witnesses' accounts, as the C++ collects them.
fn active_witness_accounts(fixture: &DatabaseFixture) -> Vec<AccountId> {
    fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .map(|witness| {
            fixture
                .db
                .get::<WitnessObject>(witness.to_object_id())
                .unwrap()
                .witness_account
        })
        .collect()
}

/// The bitasset data of an asset, cloned.
fn bitasset_data(
    fixture: &DatabaseFixture,
    asset_id: AssetId,
) -> chain_core::asset::AssetBitassetDataObject {
    fixture
        .asset(asset_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone()
}

/// `bitasset_tests/reset_backing_asset_on_witness_asset`: feeds still work
/// after changing the backing asset of a witness-fed asset.
#[test]
fn reset_backing_asset_on_witness_asset() {
    let mut fixture = fixture_for("reset_backing_asset_on_witness_asset", "bitasset_tests");
    actors!(fixture, nathan);
    let nathan_key = nathan.private_key.clone();

    let maint_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hf_time = hardfork_core_868_890_time();
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(hf_time.sec_since_epoch() - maint_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.trx.set_expiration(protocol::core::base::TimePointSec::new(
        hf_time.sec_since_epoch() - 1,
    ));

    // Create USDBIT
    let bit_usd_id = create_bitasset_cpp_defaults(&mut fixture, "USDBIT");
    let core_id = bitasset_data(&fixture, bit_usd_id)
        .options
        .short_backing_asset;

    // Update the USDBIT asset options
    change_asset_options(&mut fixture, Some(nathan.id), &nathan_key, bit_usd_id, false);

    // Create JMJBIT based on USDBIT
    let bit_jmj_id = create_bitasset_cpp_defaults(&mut fixture, "JMJBIT");
    change_asset_options(&mut fixture, Some(nathan.id), &nathan_key, bit_jmj_id, true);

    // Update the JMJBIT bitasset options
    {
        let mut new_options = bitasset_data(&fixture, bit_jmj_id).options;
        new_options.short_backing_asset = bit_usd_id;
        new_options.minimum_feeds = 1;
        let op = AssetUpdateBitassetOperation {
            asset_to_update: bit_jmj_id,
            issuer: fixture.asset(bit_jmj_id).unwrap().issuer,
            new_options,
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
        fixture.sign(&nathan_key);
        fixture.push_transaction().unwrap();
        fixture.generate_block();
        fixture.trx_clear();
    }

    // Grab active witnesses
    let active_witnesses = active_witness_accounts(&fixture);
    require_eq!(active_witnesses.len(), 9usize);

    // Adding price feed 1
    publish_feed_prices(
        &mut fixture,
        active_witnesses[0],
        bit_usd_id,
        1,
        bit_jmj_id,
        300,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 300.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
    }

    // Adding price feed 2
    publish_feed_prices(
        &mut fixture,
        active_witnesses[1],
        bit_usd_id,
        1,
        bit_jmj_id,
        100,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 300.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
    }

    // Adding price feed 3
    publish_feed_prices(
        &mut fixture,
        active_witnesses[2],
        bit_usd_id,
        1,
        bit_jmj_id,
        1,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 100.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
    }

    // Change underlying asset of bit_jmj from bit_usd to core
    change_backing_asset(&mut fixture, &nathan_key, bit_jmj_id, core_id);

    // Verify feed producers have not been reset
    check_eq!(bitasset_data(&fixture, bit_jmj_id).feeds.len(), 3usize);

    // With underlying bitasset changed from one to another, price feeds
    // should still be publish-able. Re-adding Witness 1 price feed.
    publish_feed_prices(
        &mut fixture,
        active_witnesses[0],
        core_id,
        1,
        bit_jmj_id,
        30,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 1.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
        check!(
            bitasset.current_feed.core_exchange_rate.base.asset_id
                != bitasset.current_feed.core_exchange_rate.quote.asset_id
        );
    }

    // Re-adding Witness 2 price feed
    publish_feed_prices(
        &mut fixture,
        active_witnesses[1],
        core_id,
        1,
        bit_jmj_id,
        100,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 100.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
    }

    // Advance to after hard fork
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(hf_time.sec_since_epoch() + 1),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.trx.set_expiration(protocol::core::base::TimePointSec::new(
        hf_time.sec_since_epoch() + 2 * 3600,
    ));

    // After hardfork, 1 feed should have been erased
    check_eq!(bitasset_data(&fixture, bit_jmj_id).feeds.len(), 2usize);

    // After hardfork, change underlying asset of bit_jmj from core to bit_usd
    change_backing_asset(&mut fixture, &nathan_key, bit_jmj_id, bit_usd_id);

    // Verify feed producers have been reset
    check_eq!(bitasset_data(&fixture, bit_jmj_id).feeds.len(), 0usize);

    // With underlying bitasset changed from one to another, price feeds
    // should still be publish-able. Re-adding Witness 1 price feed.
    publish_feed_prices(
        &mut fixture,
        active_witnesses[0],
        bit_usd_id,
        1,
        bit_jmj_id,
        30,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 30.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
        check!(
            bitasset.current_feed.core_exchange_rate.base.asset_id
                != bitasset.current_feed.core_exchange_rate.quote.asset_id
        );
    }
}

/// `bitasset_tests/reset_backing_asset_on_non_witness_asset`: feeds work
/// after changing the backing asset of an asset fed by explicit producers.
#[test]
fn reset_backing_asset_on_non_witness_asset() {
    let mut fixture = fixture_for(
        "reset_backing_asset_on_non_witness_asset",
        "bitasset_tests",
    );
    actors!(fixture, nathan, dan, ben, vikram);
    let nathan_key = nathan.private_key.clone();

    let maint_interval = fixture
        .db
        .get_global_properties()
        .parameters
        .maintenance_interval;
    let hf_time = hardfork_core_868_890_time();
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(hf_time.sec_since_epoch() - maint_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.trx.set_expiration(protocol::core::base::TimePointSec::new(
        hf_time.sec_since_epoch() - 1,
    ));

    // Create USDBIT
    let bit_usd_id = create_bitasset_cpp_defaults(&mut fixture, "USDBIT");
    let core_id = bitasset_data(&fixture, bit_usd_id)
        .options
        .short_backing_asset;

    // Update the USDBIT asset options
    change_asset_options(&mut fixture, Some(nathan.id), &nathan_key, bit_usd_id, false);

    // Create JMJBIT based on USDBIT
    let bit_jmj_id = create_bitasset_cpp_defaults(&mut fixture, "JMJBIT");
    change_asset_options(&mut fixture, Some(nathan.id), &nathan_key, bit_jmj_id, false);

    // Update the JMJBIT bitasset options
    {
        let mut new_options = bitasset_data(&fixture, bit_jmj_id).options;
        new_options.short_backing_asset = bit_usd_id;
        new_options.minimum_feeds = 1;
        let op = AssetUpdateBitassetOperation {
            asset_to_update: bit_jmj_id,
            issuer: fixture.asset(bit_jmj_id).unwrap().issuer,
            new_options,
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
        fixture.sign(&nathan_key);
        fixture.push_transaction().unwrap();
        fixture.generate_block();
        fixture.trx_clear();
    }

    // Set feed producers for JMJBIT
    update_feed_producers(&mut fixture, bit_jmj_id, &[dan.id, ben.id, vikram.id]);

    // Verify feed producers are registered for JMJBIT
    {
        let object = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(object.feeds.len(), 3usize);
        check!(
            object
                .current_feed
                .as_price_feed()
                .margin_call_params_equal(&PriceFeed::default())
        );
        check_eq!(bit_usd_id, object.options.short_backing_asset);
    }

    // Adding Vikram's price feed
    publish_feed_prices(
        &mut fixture,
        vikram.id,
        bit_usd_id,
        1,
        bit_jmj_id,
        300,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 300.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
    }

    // Adding Ben's pricing to JMJBIT
    publish_feed_prices(
        &mut fixture,
        ben.id,
        bit_usd_id,
        1,
        bit_jmj_id,
        100,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 300.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
    }

    // Adding Dan's pricing to JMJBIT
    publish_feed_prices(
        &mut fixture,
        dan.id,
        bit_usd_id,
        1,
        bit_jmj_id,
        1,
        core_id,
        None,
    );
    let bitasset = bitasset_data(&fixture, bit_jmj_id);
    check_eq!(bitasset.current_feed.settlement_price.to_real(), 100.0);
    check_eq!(
        bitasset.current_feed.maintenance_collateral_ratio,
        protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
    );
    fixture.generate_block();
    fixture.trx_clear();

    let bitasset = bitasset_data(&fixture, bit_jmj_id);
    check!(
        bitasset.current_feed.core_exchange_rate.base.asset_id
            != bitasset.current_feed.core_exchange_rate.quote.asset_id
    );

    // Change underlying asset of bit_jmj from bit_usd to core
    change_backing_asset(&mut fixture, &nathan_key, bit_jmj_id, core_id);

    // Verify feed producers have not been reset: all feeds are still there
    // and none is null.
    {
        let object = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(object.feeds.len(), 3usize);
        for (_, (_, feed)) in object.feeds.iter() {
            check!(!feed.settlement_price.is_null());
        }
    }

    // Add a new (and correct) feed price for 1 feed producer
    publish_feed_prices(
        &mut fixture,
        vikram.id,
        core_id,
        1,
        bit_jmj_id,
        300,
        core_id,
        None,
    );

    // Advance to past hard fork
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(hf_time.sec_since_epoch() + maint_interval),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.trx.set_expiration(protocol::core::base::TimePointSec::new(
        hf_time.sec_since_epoch() + 48 * 3600,
    ));

    // Verify that the incorrect feeds have been corrected
    {
        let object = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(object.feeds.len(), 3usize);
        let mut nan_count = 0;
        for (_, (_, feed)) in object.feeds.iter() {
            if feed.settlement_price.is_null() {
                nan_count += 1;
            }
        }
        check_eq!(nan_count, 2);
    }

    // After hardfork, change underlying asset of bit_jmj from core to bit_usd
    change_backing_asset(&mut fixture, &nathan_key, bit_jmj_id, bit_usd_id);

    // Verify feed producers have been reset: every feed is null
    {
        let object = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(object.feeds.len(), 3usize);
        for (_, (_, feed)) in object.feeds.iter() {
            check!(feed.settlement_price.is_null());
        }
    }

    // With underlying bitasset changed from one to another, price feeds
    // should still be publish-able.
    publish_feed_prices(
        &mut fixture,
        vikram.id,
        bit_usd_id,
        1,
        bit_jmj_id,
        30,
        core_id,
        None,
    );
    {
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 30.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );

        // Adding Ben's pricing to JMJBIT
        publish_feed_prices(
            &mut fixture,
            ben.id,
            bit_usd_id,
            1,
            bit_jmj_id,
            25,
            core_id,
            None,
        );
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 30.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );

        // Adding Dan's pricing to JMJBIT
        publish_feed_prices(
            &mut fixture,
            dan.id,
            bit_usd_id,
            1,
            bit_jmj_id,
            10,
            core_id,
            None,
        );
        let bitasset = bitasset_data(&fixture, bit_jmj_id);
        check_eq!(bitasset.current_feed.settlement_price.to_real(), 25.0);
        check_eq!(
            bitasset.current_feed.maintenance_collateral_ratio,
            protocol::types::config::DEFAULT_MAINTENANCE_COLLATERAL_RATIO as u16
        );
        check!(
            bitasset.current_feed.core_exchange_rate.base.asset_id
                != bitasset.current_feed.core_exchange_rate.quote.asset_id
        );
    }
}

/// `bitasset_tests/bitasset_secondary_index`: the `by_short_backing_asset`
/// secondary index groups the bitassets by their backing asset.
#[test]
fn bitasset_secondary_index() {
    let mut fixture = fixture_for("bitasset_secondary_index", "bitasset_tests");
    actors!(fixture, nathan);
    let nathan_key = nathan.private_key.clone();

    let core_id = AssetId::default();

    // Make 5 coins backed by core
    for i in 0..5 {
        create_bitasset_backed(&mut fixture, i, core_id, &nathan_key);
    }
    // Make the next 5 (10-14) be backed by COIN1
    let coin1_id = fixture.get_asset("COIN1TEST").unwrap();
    for i in 5..10 {
        create_bitasset_backed(&mut fixture, i, coin1_id, &nathan_key);
    }
    // Make the next 5 (15-19) be backed by COIN2
    let coin2_id = fixture.get_asset("COIN2TEST").unwrap();
    for i in 10..15 {
        create_bitasset_backed(&mut fixture, i, coin2_id, &nathan_key);
    }
    // Make the last 5 be backed by core
    for i in 15..20 {
        create_bitasset_backed(&mut fixture, i, core_id, &nathan_key);
    }

    let index = fixture
        .db
        .get_index_type::<AssetBitassetDataIndex>()
        .unwrap();
    let indices = index.indices();

    let mut core_count = 0;
    if let Some(ids) = indices.by_short_backing_asset.find(&core_id) {
        for id in ids {
            let data = indices.get(*id).unwrap();
            check_eq!(data.options.short_backing_asset, core_id);
            core_count += 1;
        }
    }
    let mut coin1_count = 0;
    if let Some(ids) = indices.by_short_backing_asset.find(&coin1_id) {
        for id in ids {
            let data = indices.get(*id).unwrap();
            check_eq!(data.options.short_backing_asset, coin1_id);
            coin1_count += 1;
        }
    }
    let mut coin2_count = 0;
    if let Some(ids) = indices.by_short_backing_asset.find(&coin2_id) {
        for id in ids {
            let data = indices.get(*id).unwrap();
            check_eq!(data.options.short_backing_asset, coin2_id);
            coin2_count += 1;
        }
    }

    check!(core_count >= 10);
    check_eq!(coin1_count, 5);
    check_eq!(coin2_count, 5);
}

/// The assets of `create_assets_922_931` in the C++ file.
struct Assets922931 {
    bit_usd: AssetId,
    bit_usdbacked: AssetId,
    bit_usdbacked2: AssetId,
    bit_child_bitasset: AssetId,
    bit_parent: AssetId,
    user_issued: AssetId,
    six_precision: AssetId,
    prediction: AssetId,
}

/// `create_assets_922_931` of the C++ file.
fn create_assets_922_931(fixture: &mut DatabaseFixture) -> Assets922931 {
    let bit_usd = create_bitasset_default(fixture, "USDBIT", COMMITTEE_ACCOUNT);
    let bit_usdbacked = fixture
        .create_bitasset(
            "USDBACKED",
            COMMITTEE_ACCOUNT,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            bit_usd,
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let bit_usdbacked2 = fixture
        .create_bitasset(
            "USDBACKEDII",
            WITNESS_ACCOUNT,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            bit_usd,
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let bit_parent = create_bitasset_default(fixture, "PARENT", WITNESS_ACCOUNT);
    let bit_child_bitasset = fixture
        .create_bitasset(
            "CHILDUSER",
            WITNESS_ACCOUNT,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            bit_parent,
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let user_issued = create_uia(
        fixture,
        "USERISSUED",
        WITNESS_ACCOUNT,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let six_precision = fixture
        .create_user_issued_asset_with(
            "SIXPRECISION",
            WITNESS_ACCOUNT,
            IssuerPermissions::CHARGE_MARKET_FEE,
            Price::new(
                Asset::new(1, AssetId::new(1).unwrap()),
                Asset::new(1, AssetId::default()),
            ),
            6,
            0,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    let prediction = fixture
        .create_prediction_market(
            "PREDICTION",
            WITNESS_ACCOUNT,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            6,
            six_precision,
        )
        .unwrap();
    Assets922931 {
        bit_usd,
        bit_usdbacked,
        bit_usdbacked2,
        bit_child_bitasset,
        bit_parent,
        user_issued,
        six_precision,
        prediction,
    }
}

/// `bitasset_evaluator_wrapper::evaluate(op)`: run the `asset_update_bitasset`
/// evaluator's `do_evaluate` without applying it.
fn evaluate_bitasset_update(
    fixture: &mut DatabaseFixture,
    op: &AssetUpdateBitassetOperation,
) -> Result<OperationResult, ChainError> {
    let evaluator = AssetUpdateBitassetEvaluator;
    let mut eval_state = TransactionEvaluationState::new();
    evaluator.evaluate(
        &mut fixture.db,
        &mut eval_state,
        &Operation::AssetUpdateBitasset(op.clone()),
        false,
    )
}

/// `BOOST_CHECK( evaluator.evaluate(op).is_type<void_result>() )`.
fn check_void(result: Result<OperationResult, ChainError>) {
    match result {
        Ok(OperationResult::Void(_)) => {}
        other => fail!("expected a void result, got {other:?}"),
    }
}

/// The options of a bitasset, cloned.
fn bitasset_options(
    fixture: &DatabaseFixture,
    asset_id: AssetId,
) -> protocol::asset::asset_ops::BitassetOptions {
    bitasset_data(fixture, asset_id).options
}

/// The issuer of an asset.
fn issuer_of(fixture: &DatabaseFixture, asset_id: AssetId) -> AccountId {
    fixture.asset(asset_id).unwrap().issuer
}

/// `bitasset_tests/bitasset_evaluator_test_before_922_931`: the evaluator's
/// checks of `asset_update_bitasset` before hard fork 922/931 (most are only
/// warnings).
#[test]
fn bitasset_evaluator_test_before_922_931() {
    let mut fixture = fixture_for("bitasset_evaluator_test_before_922_931", "bitasset_tests");
    let global_params = fixture.db.get_global_properties().parameters.clone();
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                hardfork_core_922_931_time().sec_since_epoch() - global_params.maintenance_interval,
            ),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.trx.set_expiration(protocol::core::base::TimePointSec::new(
        hardfork_core_922_931_time().sec_since_epoch() - global_params.maintenance_interval
            + global_params.maximum_time_until_expiration,
    ));

    actors!(fixture, nathan, john);

    let assets = create_assets_922_931(&mut fixture);
    let bit_usd_id = assets.bit_usd;

    let mut op = AssetUpdateBitassetOperation {
        asset_to_update: bit_usd_id,
        issuer: issuer_of(&fixture, bit_usd_id),
        new_options: bitasset_options(&fixture, bit_usd_id),
        ..AssetUpdateBitassetOperation::default()
    };

    // This should pass.
    check_void(evaluate_bitasset_update(&mut fixture, &op));

    // Test with a market issued asset.
    op.asset_to_update = assets.user_issued;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "on a non-BitAsset."
    );
    op.asset_to_update = bit_usd_id;

    // Test changing issuer.
    let original_issuer = op.issuer;
    op.issuer = john.id;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Only asset issuer can update"
    );
    op.issuer = original_issuer;

    // Bad backing_asset.
    let correct_asset_id = op.new_options.short_backing_asset;
    op.new_options.short_backing_asset = AssetId::default();
    op.new_options.short_backing_asset.instance = 123;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Unable to find Object"
    );
    op.new_options.short_backing_asset = correct_asset_id;

    // Now check the things that are wrong, but still pass before HF 922/931.

    // Backed by self: the message names
    // `op.new_options.short_backing_asset == asset_obj.get_id()`.
    op.new_options.short_backing_asset = bit_usd_id;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.short_backing_asset = correct_asset_id;

    // Prediction market with different precision: the message names
    // `for a PM, asset_obj.precision != new_backing_asset.precision`.
    op.asset_to_update = assets.prediction;
    op.issuer = issuer_of(&fixture, assets.prediction);
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.asset_to_update = bit_usd_id;
    op.issuer = issuer_of(&fixture, bit_usd_id);

    // Checking the old backing asset instead of the new backing asset: the
    // messages name "to be backed by an asset which is not market issued
    // asset nor CORE" and "modified a blockchain-controlled market asset to
    // be backed by an asset which is not backed by CORE".
    op.new_options.short_backing_asset = assets.six_precision;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.short_backing_asset = assets.prediction;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.short_backing_asset = correct_asset_id;

    // CHILDUSER is a non-committee asset backed by PARENT, which is backed
    // by CORE. Cannot change PARENT's backing asset from CORE to something
    // that is not [CORE | UIA], because that would make CHILD be backed by an
    // asset that is not itself backed by CORE or a UIA. The message names
    // "but this asset is a backing asset for another MPA, which would cause
    // MPA backed by MPA backed by MPA".
    op.asset_to_update = assets.bit_parent;
    op.issuer = issuer_of(&fixture, assets.bit_parent);
    op.new_options.short_backing_asset = assets.bit_usdbacked;
    // This generates a warning in the log, but does not fail.
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    // Changing the backing asset to a UIA should work, with no warning.
    op.new_options.short_backing_asset = assets.user_issued;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    // A -> B -> C, change B to be backed by A (circular backing). The message
    // names "A cannot be backed by B which is backed by A".
    op.new_options.short_backing_asset = assets.bit_child_bitasset;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.short_backing_asset = assets.user_issued;
    // The message names "but this asset is a backing asset for a
    // committee-issued asset". CHILDCOMMITTEE is a committee asset backed by
    // PARENT, which is backed by CORE.
    fixture
        .create_bitasset(
            "CHILDCOMMITTEE",
            COMMITTEE_ACCOUNT,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            assets.bit_parent,
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    // It should again work, generating 2 warnings in the log: 1 for the
    // above, and 1 new one.
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.asset_to_update = assets.bit_usd;
    op.issuer = issuer_of(&fixture, assets.bit_usd);
    op.new_options.short_backing_asset = correct_asset_id;

    // USDBACKED is backed by USDBIT (which is backed by CORE), and
    // USDBACKEDII is backed by USDBIT. USDBACKEDII must not become backed by
    // USDBACKED, since that is a MPA backed by MPA backed by MPA. The message
    // names "a BitAsset cannot be backed by a BitAsset that itself is backed
    // by a BitAsset".
    op.asset_to_update = assets.bit_usdbacked2;
    op.issuer = issuer_of(&fixture, assets.bit_usdbacked2);
    op.new_options.short_backing_asset = assets.bit_usdbacked;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    // Set everything to a more normal state.
    op.asset_to_update = assets.bit_usdbacked;
    op.issuer = issuer_of(&fixture, assets.bit_usd);
    op.new_options.short_backing_asset = AssetId::default();

    // Feed lifetime must exceed block interval: the message names
    // `op.new_options.feed_lifetime_sec <= chain_parameters.block_interval`.
    let good_feed_lifetime = op.new_options.feed_lifetime_sec;
    op.new_options.feed_lifetime_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval);
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.feed_lifetime_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval) - 1;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.feed_lifetime_sec = good_feed_lifetime;

    // Force settlement delay must exceed block interval: the message names
    // `op.new_options.force_settlement_delay_sec <=
    // chain_parameters.block_interval`.
    let good_force_settlement_delay_sec = op.new_options.force_settlement_delay_sec;
    op.new_options.force_settlement_delay_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval);
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.force_settlement_delay_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval) - 1;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    op.new_options.force_settlement_delay_sec = good_force_settlement_delay_sec;

    // This should pass.
    check_void(evaluate_bitasset_update(&mut fixture, &op));
}

/// `bitasset_tests/bitasset_evaluator_test_after_922_931`: the same sequence
/// after hard fork 922/931, where the wrong updates are rejected.
#[test]
fn bitasset_evaluator_test_after_922_931() {
    let mut fixture = fixture_for("bitasset_evaluator_test_after_922_931", "bitasset_tests");
    let global_params = fixture.db.get_global_properties().parameters.clone();
    fixture
        .generate_blocks_until(
            protocol::core::base::TimePointSec::new(
                hardfork_core_922_931_time().sec_since_epoch() + global_params.maintenance_interval,
            ),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.trx.set_expiration(protocol::core::base::TimePointSec::new(
        hardfork_core_922_931_time().sec_since_epoch() + global_params.maintenance_interval
            + global_params.maximum_time_until_expiration,
    ));

    actors!(fixture, nathan, john);

    let assets = create_assets_922_931(&mut fixture);
    let bit_usd_id = assets.bit_usd;

    let mut op = AssetUpdateBitassetOperation {
        asset_to_update: bit_usd_id,
        issuer: issuer_of(&fixture, bit_usd_id),
        new_options: bitasset_options(&fixture, bit_usd_id),
        ..AssetUpdateBitassetOperation::default()
    };

    // This should pass.
    check_void(evaluate_bitasset_update(&mut fixture, &op));

    // Test with a market issued asset.
    op.asset_to_update = assets.user_issued;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Cannot update BitAsset-specific settings on a non-BitAsset"
    );
    op.asset_to_update = bit_usd_id;

    // Test changing issuer.
    let original_issuer = op.issuer;
    op.issuer = john.id;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Only asset issuer can update"
    );
    op.issuer = original_issuer;

    // Bad backing_asset.
    let correct_asset_id = op.new_options.short_backing_asset;
    op.new_options.short_backing_asset = AssetId::default();
    op.new_options.short_backing_asset.instance = 123;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Unable to find"
    );
    op.new_options.short_backing_asset = correct_asset_id;

    // Now check the things that are wrong and won't pass after HF 922/931.

    // Backed by itself.
    op.new_options.short_backing_asset = bit_usd_id;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Cannot update an asset to be backed by itself"
    );
    op.new_options.short_backing_asset = correct_asset_id;

    // Prediction market with different precision.
    op.asset_to_update = assets.prediction;
    op.issuer = issuer_of(&fixture, assets.prediction);
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "The precision of the asset and backing asset must"
    );
    op.asset_to_update = bit_usd_id;
    op.issuer = issuer_of(&fixture, bit_usd_id);

    // Correctly checking the new backing asset rather than the old one.
    op.new_options.short_backing_asset = assets.six_precision;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "which is not market issued asset nor CORE."
    );
    op.new_options.short_backing_asset = assets.prediction;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "which is not backed by CORE"
    );
    op.new_options.short_backing_asset = correct_asset_id;

    // CHILD is a non-committee asset backed by PARENT, which is backed by
    // CORE. Attempting to change PARENT to be backed by a non-core and
    // non-user-issued asset.
    op.asset_to_update = assets.bit_parent;
    op.issuer = issuer_of(&fixture, assets.bit_parent);
    op.new_options.short_backing_asset = assets.bit_usdbacked;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "A non-blockchain controlled BitAsset would be invalidated"
    );
    // Changing the backing asset to a UIA should work.
    op.new_options.short_backing_asset = assets.user_issued;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    // A -> B -> C, change B to be backed by A (circular backing).
    op.new_options.short_backing_asset = assets.bit_child_bitasset;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "'A' backed by 'B' backed by 'A'"
    );
    op.new_options.short_backing_asset = assets.user_issued;
    check_void(evaluate_bitasset_update(&mut fixture, &op));
    // Creating CHILDCOMMITTEE: a committee asset backed by PARENT, which is
    // backed by CORE. Changing PARENT's backing asset elsewhere would
    // invalidate it.
    fixture
        .create_bitasset(
            "CHILDCOMMITTEE",
            COMMITTEE_ACCOUNT,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            assets.bit_parent,
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "A blockchain-controlled market asset would be invalidated"
    );
    op.asset_to_update = assets.bit_usd;
    op.issuer = issuer_of(&fixture, assets.bit_usd);
    op.new_options.short_backing_asset = correct_asset_id;

    // MPA -> MPA -> MPA not allowed.
    op.asset_to_update = assets.bit_usdbacked2;
    op.issuer = issuer_of(&fixture, assets.bit_usdbacked2);
    op.new_options.short_backing_asset = assets.bit_usdbacked;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "A BitAsset cannot be backed by a BitAsset that itself is backed by a BitAsset"
    );
    // Set everything to a more normal state.
    op.asset_to_update = assets.bit_usdbacked;
    op.issuer = issuer_of(&fixture, assets.bit_usd);
    op.new_options.short_backing_asset = AssetId::default();

    // Feed lifetime less than or equal to block interval.
    let good_feed_lifetime = op.new_options.feed_lifetime_sec;
    op.new_options.feed_lifetime_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval);
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Feed lifetime must exceed block"
    );
    op.new_options.feed_lifetime_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval) - 1;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Feed lifetime must exceed block"
    );
    op.new_options.feed_lifetime_sec = good_feed_lifetime;

    // Force settlement delay less than or equal to block interval.
    let good_force_settlement_delay_sec = op.new_options.force_settlement_delay_sec;
    op.new_options.force_settlement_delay_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval);
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Force settlement delay must"
    );
    op.new_options.force_settlement_delay_sec =
        u32::from(fixture.db.get_global_properties().parameters.block_interval) - 1;
    require_exception_with_text!(
        evaluate_bitasset_update(&mut fixture, &op),
        "Force settlement delay must"
    );
    op.new_options.force_settlement_delay_sec = good_force_settlement_delay_sec;

    // This should pass.
    check_void(evaluate_bitasset_update(&mut fixture, &op));
}

/// The body of `bitasset_tests/hf_890_test`, shared with the `hf1270` and
/// `hf2481` variants (the C++ wrappers set the fixture's flag and `INVOKE`
/// it). The flags are read from `fixture.options`.
fn pass_hf_890(fixture: &mut DatabaseFixture) {
    let skip = Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES
        | Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_BLOCK_SIZE_CHECK
        | Database::SKIP_TAPOS_CHECK
        | Database::SKIP_MERKLE_CHECK;
    fixture
        .generate_blocks_until(hardfork_615_time(), true, skip)
        .unwrap(); // get around Graphene issue #615 feed expiration bug
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, skip)
        .unwrap();

    let mut hf_time = hardfork_core_868_890_time();
    if fixture.options.hf2481 {
        hf_time = hardfork_core_2481_time();
    } else if fixture.options.hf1270 {
        hf_time = hardfork_core_1270_time();
    }

    for i in 0..2 {
        let mut blocks = 0u32;
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;

        if i == 1 {
            // Go beyond hard fork.
            blocks += fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(hf_time.sec_since_epoch() - mi),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            blocks += fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        }
        fixture.set_expiration();

        // `*fixture` reborrows the `&mut` binding, which `actors!` needs.
        actors!(*fixture, buyer, seller, borrower, feedproducer);

        let init_balance = 1_000_000i64;

        fixture
            .transfer(fixture.committee_account, buyer.id, core(init_balance))
            .unwrap();
        fixture
            .transfer(fixture.committee_account, borrower.id, core(init_balance))
            .unwrap();

        let usd_id = create_bitasset_default(fixture, "USDBIT", feedproducer.id);

        {
            // Change feed lifetime.
            let mut new_options = bitasset_options(fixture, usd_id);
            new_options.feed_lifetime_sec = 600;
            let op = AssetUpdateBitassetOperation {
                asset_to_update: usd_id,
                issuer: issuer_of(fixture, usd_id),
                new_options,
                ..AssetUpdateBitassetOperation::default()
            };
            fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
            fixture.push_transaction().unwrap();
            fixture.trx_clear();
        }

        // Prepare feed data.
        let mut current_feed = PriceFeed::default();
        current_feed.maintenance_collateral_ratio = 1750;
        current_feed.maximum_short_squeeze_ratio = 1100;

        // Set price feed.
        update_feed_producers(fixture, usd_id, &[feedproducer.id]);
        current_feed.settlement_price =
            protocol::asset::asset::asset_div(&Asset::new(100, usd_id), &core(5)).unwrap();
        publish_feed(fixture, usd_id, feedproducer.id, &current_feed, None);

        // Place some collateralized orders: start out with 300% collateral,
        // call price is 15/175 CORE/USD = 60/700.
        borrow(
            fixture,
            borrower.id,
            Asset::new(100, usd_id),
            core(15),
        );

        fixture
            .transfer(borrower.id, seller.id, Asset::new(100, usd_id))
            .unwrap();

        // Adjust price feed to get call order into margin call territory.
        current_feed.settlement_price =
            protocol::asset::asset::asset_div(&Asset::new(100, usd_id), &core(10)).unwrap();
        publish_feed(fixture, usd_id, feedproducer.id, &current_feed, None);
        // Settlement price = 100 USD / 10 CORE, mssp = 100/11 USD/CORE.

        // Let the feed expire.
        let target = protocol::core::base::TimePointSec::new(
            fixture.head_block_time().sec_since_epoch() + 1200,
        );
        blocks += fixture.generate_blocks_until(target, true, skip).unwrap();
        fixture.set_expiration();

        // Check: median feed should be null.
        check!(bitasset_data(fixture, usd_id)
            .current_feed
            .settlement_price
            .is_null());

        // Place a sell order; it won't be matched with the call order.
        let sell_id = create_sell_order(
            fixture,
            seller.id,
            Asset::new(10, usd_id),
            core(1),
            maximum_time(),
            Price::unit_price(AssetId::default()),
        )
        .expect("the sell order is not filled");

        {
            // Change feed lifetime to longer.
            let head = fixture.head_block_time();
            let mut new_options = bitasset_options(fixture, usd_id);
            // The C++ does this in uint32 arithmetic; it wraps when the head
            // is already beyond the target, which only makes the lifetime
            // huge.
            new_options.feed_lifetime_sec = hf_time
                .sec_since_epoch()
                .wrapping_sub(head.sec_since_epoch())
                .wrapping_add(mi)
                .wrapping_add(1800);
            let op = AssetUpdateBitassetOperation {
                asset_to_update: usd_id,
                issuer: issuer_of(fixture, usd_id),
                new_options,
                ..AssetUpdateBitassetOperation::default()
            };
            fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
            fixture.push_transaction().unwrap();
            fixture.trx_clear();
        }

        // Check.
        if i == 0 {
            // Before hard fork, median feed is still null, and the limit
            // order is still there.
            check!(bitasset_data(fixture, usd_id)
                .current_feed
                .settlement_price
                .is_null());
            check!(fixture
                .db
                .find::<LimitOrderObject>(sell_id)
                .unwrap()
                .is_some());

            // Go beyond hard fork.
            blocks += fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(hf_time.sec_since_epoch() - mi),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            blocks += fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        }

        // After hard fork, median feed should become valid, and the limit
        // order should be filled.
        {
            check_eq!(
                bitasset_data(fixture, usd_id).current_feed.settlement_price,
                current_feed.settlement_price
            );
            check!(fixture
                .db
                .find::<LimitOrderObject>(sell_id)
                .unwrap()
                .is_none());
        }

        // Undo the above transactions and reset.
        fixture
            .generate_block_with(skip, &parity_vectors::keys::null_private_key(), 0);
        blocks += 1;
        while blocks > 0 {
            fixture.pop_block().unwrap();
            blocks -= 1;
        }
    }
}

/// `bitasset_tests/hf_890_test`.
#[test]
fn hf_890_test() {
    let mut fixture = fixture_for("hf_890_test", "bitasset_tests");
    pass_hf_890(&mut fixture);
}

/// `bitasset_tests/hf_890_test_hf1270`: `hf_890_test` with `hf1270` set.
#[test]
fn hf_890_test_hf1270() {
    let mut fixture = fixture_for("hf_890_test_hf1270", "bitasset_tests");
    fixture.options.hf1270 = true;
    pass_hf_890(&mut fixture);
}

/// `bitasset_tests/hf_890_test_hf2481`: `hf_890_test` with `hf2481` set.
#[test]
fn hf_890_test_hf2481() {
    let mut fixture = fixture_for("hf_890_test_hf2481", "bitasset_tests");
    fixture.options.hf2481 = true;
    pass_hf_890(&mut fixture);
}

/// `HARDFORK_CORE_935_TIME` (`CORE_935.hf`): the marker of this test, at the
/// same time as `HARDFORK_CORE_868_890_TIME`. The `chain_core::hardfork`
/// module has no accessor for it because no ported chain code reads it.
fn hardfork_core_935_time() -> protocol::core::base::TimePointSec {
    protocol::core::base::TimePointSec::new(1_532_008_920)
}

/// Whether a limit order still exists.
fn limit_order_exists(fixture: &DatabaseFixture, order_id: protocol::types::object_id::ObjectIdType) -> bool {
    fixture
        .db
        .find::<LimitOrderObject>(order_id)
        .unwrap()
        .is_some()
}

/// `bitasset_tests/hf_1270_test`: call price inconsistencies when the median
/// MCR or MSSR changes, across the 890 / 935 / 1270 / BSIP 77 / 2481 forks.
#[test]
fn hf_1270_test() {
    let mut fixture = fixture_for("hf_1270_test", "bitasset_tests");
    let skip = Database::SKIP_WITNESS_SIGNATURE
        | Database::SKIP_TRANSACTION_SIGNATURES
        | Database::SKIP_TRANSACTION_DUPE_CHECK
        | Database::SKIP_BLOCK_SIZE_CHECK
        | Database::SKIP_TAPOS_CHECK
        | Database::SKIP_MERKLE_CHECK;
    fixture
        .generate_blocks_until(hardfork_615_time(), true, skip)
        .unwrap(); // get around Graphene issue #615 feed expiration bug
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, skip)
        .unwrap();
    fixture.generate_block_with(skip, &parity_vectors::keys::null_private_key(), 0);

    for i in 0..12 {
        // idump((i))
        eprintln!("i = {i}");
        let mut blocks = 0u32;
        let mi = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;

        if i == 2 {
            // Go beyond hard fork 890 (which is the same as 935).
            fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(
                        hardfork_core_868_890_time().sec_since_epoch() - mi,
                    ),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        } else if i == 6 {
            // Go beyond hard fork 1270.
            fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(
                        hardfork_core_1270_time().sec_since_epoch() - mi,
                    ),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        } else if i == 8 {
            // Go beyond hard fork BSIP 77.
            fixture
                .generate_blocks_until(hardfork_bsip_77_time(), true, skip)
                .unwrap();
        } else if i == 10 {
            // Go beyond hard fork 2481.
            fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(
                        hardfork_core_2481_time().sec_since_epoch() - mi,
                    ),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        }
        fixture.set_expiration();

        actors!(fixture, seller, borrower, feedproducer, feedproducer2, feedproducer3);

        let init_balance = 1_000_000i64;
        fixture
            .transfer(fixture.committee_account, borrower.id, core(init_balance))
            .unwrap();

        let usd_id = create_bitasset_default(&mut fixture, "USDBIT", feedproducer.id);

        {
            // Set a short feed lifetime.
            let mut new_options = bitasset_options(&fixture, usd_id);
            new_options.feed_lifetime_sec = 300;
            let op = AssetUpdateBitassetOperation {
                asset_to_update: usd_id,
                issuer: issuer_of(&fixture, usd_id),
                new_options,
                ..AssetUpdateBitassetOperation::default()
            };
            fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
            fixture.push_transaction().unwrap();
            fixture.trx_clear();
        }

        // Set feed producers.
        update_feed_producers(
            &mut fixture,
            usd_id,
            &[feedproducer.id, feedproducer2.id, feedproducer3.id],
        );

        // Prepare feed data.
        let mut current_feed = PriceFeed::default();
        if i % 2 == 0 {
            // MCR test.
            current_feed.maintenance_collateral_ratio = 3500;
            current_feed.maximum_short_squeeze_ratio = 1100;
            current_feed.settlement_price =
                protocol::asset::asset::asset_div(&Asset::new(100, usd_id), &core(5)).unwrap();
        } else {
            // MSSR test.
            current_feed.maintenance_collateral_ratio = 1750;
            current_feed.maximum_short_squeeze_ratio = 1250;
            current_feed.settlement_price =
                protocol::asset::asset::asset_div(&Asset::new(100, usd_id), &core(10)).unwrap();
            // mssp = 1000/125.
        }

        // Set 2 price feeds which should call some later.
        publish_feed(&mut fixture, usd_id, feedproducer.id, &current_feed, None);
        publish_feed(&mut fixture, usd_id, feedproducer2.id, &current_feed, None);

        // Check median.
        check_eq!(
            bitasset_data(&fixture, usd_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        if i % 2 == 0 {
            // MCR test, MCR should be 350%.
            check_eq!(
                bitasset_data(&fixture, usd_id)
                    .current_feed
                    .maintenance_collateral_ratio,
                3500
            );
        } else {
            // MSSR test, MSSR should be 125%.
            check_eq!(
                bitasset_data(&fixture, usd_id)
                    .current_feed
                    .maximum_short_squeeze_ratio,
                1250
            );
        }

        // Generate some blocks, let the feeds expire.
        let target = protocol::core::base::TimePointSec::new(
            fixture.head_block_time().sec_since_epoch() + 360,
        );
        blocks += fixture.generate_blocks_until(target, true, skip).unwrap();
        fixture.set_expiration();

        // Check median, should be null.
        check!(bitasset_data(&fixture, usd_id)
            .current_feed
            .settlement_price
            .is_null());

        // Publish a new feed with 175% MCR and 110% MSSR.
        current_feed.settlement_price =
            protocol::asset::asset::asset_div(&Asset::new(100, usd_id), &core(5)).unwrap();
        current_feed.maintenance_collateral_ratio = 1750;
        current_feed.maximum_short_squeeze_ratio = 1100;
        publish_feed(&mut fixture, usd_id, feedproducer3.id, &current_feed, None);

        // Check median: MCR would be 175%, MSSR would be 110%.
        check_eq!(
            bitasset_data(&fixture, usd_id).current_feed.settlement_price,
            current_feed.settlement_price
        );
        check_eq!(
            bitasset_data(&fixture, usd_id)
                .current_feed
                .maintenance_collateral_ratio,
            1750
        );
        check_eq!(
            bitasset_data(&fixture, usd_id)
                .current_feed
                .maximum_short_squeeze_ratio,
            1100
        );

        // Place some collateralized orders: start out with 300% collateral,
        // call price is 15/175 CORE/USD = 60/700.
        borrow(
            &mut fixture,
            borrower.id,
            Asset::new(100, usd_id),
            core(15),
        );

        fixture
            .transfer(borrower.id, seller.id, Asset::new(100, usd_id))
            .unwrap();

        if i % 2 == 1 {
            // MSSR test: publish a new feed to put the call order into margin
            // call territory.
            current_feed.settlement_price =
                protocol::asset::asset::asset_div(&Asset::new(100, usd_id), &core(10)).unwrap();
            current_feed.maintenance_collateral_ratio = 1750;
            current_feed.maximum_short_squeeze_ratio = 1100;
            publish_feed(&mut fixture, usd_id, feedproducer3.id, &current_feed, None);
            // mssp = 100/11.
        }

        // Place a sell order; it won't be matched with the call order now.
        // For the MCR test, the sell order is at feed price (100/5); when the
        // median MCR changes to 350%, the call order with 300% collateral is
        // in margin call territory, and the limit order should be filled. For
        // the MSSR test, the sell order is above 110% of the feed price
        // (100/10) but below 125% of it; when the median MSSR changes to 125%,
        // the call order is matched and the limit order should be filled.
        let sell_id = if i % 2 == 0 {
            // MCR test.
            create_sell_order(
                &mut fixture,
                seller.id,
                Asset::new(20, usd_id),
                core(1),
                maximum_time(),
                Price::unit_price(AssetId::default()),
            )
            .expect("the sell order is not filled")
        } else {
            // MSSR test.
            create_sell_order(
                &mut fixture,
                seller.id,
                Asset::new(8, usd_id),
                core(1),
                maximum_time(),
                Price::unit_price(AssetId::default()),
            )
            .expect("the sell order is not filled")
        };

        {
            // Change feed lifetime to longer, so all 3 feeds are valid.
            let head = fixture.head_block_time();
            let mut new_options = bitasset_options(&fixture, usd_id);
            // The C++ does this in uint32 arithmetic; it wraps when the head
            // is already beyond the target, which only makes the lifetime
            // huge.
            new_options.feed_lifetime_sec = hardfork_core_1270_time()
                .sec_since_epoch()
                .wrapping_add(mi * 3)
                .wrapping_add(86400 * 2)
                .wrapping_sub(head.sec_since_epoch());
            let op = AssetUpdateBitassetOperation {
                asset_to_update: usd_id,
                issuer: issuer_of(&fixture, usd_id),
                new_options,
                ..AssetUpdateBitassetOperation::default()
            };
            fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
            fixture.push_transaction().unwrap();
            fixture.trx_clear();
        }

        let mut affected_by_hf_343 = false;

        if i / 2 == 0 {
            // Before hard fork 890.
            check_eq!(
                bitasset_data(&fixture, usd_id).current_feed.settlement_price,
                current_feed.settlement_price
            );
            check_eq!(
                bitasset_data(&fixture, usd_id)
                    .current_feed
                    .maintenance_collateral_ratio,
                1750
            );
            check_eq!(
                bitasset_data(&fixture, usd_id)
                    .current_feed
                    .maximum_short_squeeze_ratio,
                1100
            );
            // Limit order is still there.
            check!(limit_order_exists(&fixture, sell_id));

            // Go beyond hard fork 890.
            blocks += fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(
                        hardfork_core_868_890_time().sec_since_epoch() - mi,
                    ),
                    true,
                    skip,
                )
                .unwrap();
            let was_before_hf_343 = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time
                <= hardfork_core_343_time();

            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            blocks += fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
            let now_after_hf_343 = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time
                > hardfork_core_343_time();

            if was_before_hf_343 && now_after_hf_343 {
                // If hf 343 executed at the same maintenance interval, it was
                // actually after hf 890.
                affected_by_hf_343 = true;
            }
        }

        // After hard fork 890, if it is before hard fork 935.
        if fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time
            <= hardfork_core_935_time()
        {
            // Median should have changed.
            check_eq!(
                bitasset_data(&fixture, usd_id).current_feed.settlement_price,
                current_feed.settlement_price
            );
            if i % 2 == 0 {
                // MCR test: median MCR should be 350% and the order is not
                // filled except when i = 0.
                check_eq!(
                    bitasset_data(&fixture, usd_id)
                        .current_feed
                        .maintenance_collateral_ratio,
                    3500
                );
                if affected_by_hf_343 {
                    check!(!limit_order_exists(&fixture, sell_id));
                } else {
                    // MCR bug, order still there.
                    check!(limit_order_exists(&fixture, sell_id));
                }
            } else {
                // MSSR test: MSSR should be 125% and the order is filled.
                check_eq!(
                    bitasset_data(&fixture, usd_id)
                        .current_feed
                        .maximum_short_squeeze_ratio,
                    1250
                );
                check!(!limit_order_exists(&fixture, sell_id)); // order filled
            }

            // Go beyond hard fork 935.
            blocks += fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(
                        hardfork_core_935_time().sec_since_epoch() - mi,
                    ),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            blocks += fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        }

        // After hard fork 935, the limit order is filled only for the MSSR
        // test.
        if fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time
            > hardfork_core_935_time()
            && fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time
                <= hardfork_core_1270_time()
        {
            // Check median.
            check_eq!(
                bitasset_data(&fixture, usd_id).current_feed.settlement_price,
                current_feed.settlement_price
            );
            if i % 2 == 0 {
                // MCR test: median MCR should be 350% and the order is not
                // filled except when i = 0.
                check_eq!(
                    bitasset_data(&fixture, usd_id)
                        .current_feed
                        .maintenance_collateral_ratio,
                    3500
                );
                if affected_by_hf_343 {
                    check!(!limit_order_exists(&fixture, sell_id));
                } else {
                    // MCR bug, order still there.
                    check!(limit_order_exists(&fixture, sell_id));
                }
            } else {
                // MSSR test: MSSR should be 125% and the order is filled.
                check_eq!(
                    bitasset_data(&fixture, usd_id)
                        .current_feed
                        .maximum_short_squeeze_ratio,
                    1250
                );
                check!(!limit_order_exists(&fixture, sell_id)); // order filled
            }

            // Go beyond hard fork 1270.
            blocks += fixture
                .generate_blocks_until(
                    protocol::core::base::TimePointSec::new(
                        hardfork_core_1270_time().sec_since_epoch() - mi,
                    ),
                    true,
                    skip,
                )
                .unwrap();
            let next_maintenance = fixture
                .db
                .get_dynamic_global_properties()
                .next_maintenance_time;
            blocks += fixture
                .generate_blocks_until(next_maintenance, true, skip)
                .unwrap();
        }

        // After hard fork 1270, the limit order should be filled for the MCR
        // test.
        if fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time
            > hardfork_core_1270_time()
        {
            // Check median.
            check_eq!(
                bitasset_data(&fixture, usd_id).current_feed.settlement_price,
                current_feed.settlement_price
            );
            if i % 2 == 0 {
                // MCR test, order filled.
                check_eq!(
                    bitasset_data(&fixture, usd_id)
                        .current_feed
                        .maintenance_collateral_ratio,
                    3500
                );
                check!(!limit_order_exists(&fixture, sell_id));
            }
        }

        // Undo the above transactions and reset.
        fixture.generate_block_with(skip, &parity_vectors::keys::null_private_key(), 0);
        blocks += 1;
        while blocks > 0 {
            fixture.pop_block().unwrap();
            blocks -= 1;
        }
    }
}

/// The accumulated collateral fees of an asset.
fn accumulated_collateral_fees(fixture: &DatabaseFixture, asset_id: AssetId) -> i64 {
    let dynamic_id = fixture
        .asset(asset_id)
        .unwrap()
        .dynamic_asset_data_id
        .to_object_id();
    fixture
        .db
        .get::<AssetDynamicDataObject>(dynamic_id)
        .unwrap()
        .accumulated_collateral_fees
}

/// `bitasset_tests/change_backing_asset_prohibitions`: claiming collateral
/// asset fees, and the prohibition on changing the backing asset while
/// unclaimed collateral fees remain.
#[test]
fn change_backing_asset_prohibitions() {
    let mut fixture = fixture_for("change_backing_asset_prohibitions", "bitasset_tests");
    fixture.trx_clear();
    fixture.set_expiration();

    actors!(fixture, smartissuer, feedproducer);
    actors!(fixture, jill, izzy);
    actors!(fixture, alice);

    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let market_fee_percent = 20 * 100u16;
    fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            cer,
            2,
            market_fee_percent,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();
    let jillcoin = fixture.get_asset("JCOIN").unwrap();
    let jillcoin_unit = 100i64; // 100 satoshi JILLCOIN in 1 JILLCOIN

    fixture
        .create_user_issued_asset_with(
            "ICOIN",
            izzy.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            cer,
            2,
            market_fee_percent,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.generate_block();
    let izzycoin = fixture.get_asset("ICOIN").unwrap();

    // Create the smart asset backed by JCOIN.
    let smartbit_market_fee_percent = 2 * 100u16;
    let smartbit = fixture
        .create_bitasset(
            "SMARTBIT",
            smartissuer.id,
            smartbit_market_fee_percent,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            jillcoin,
            fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    // Obtain the asset object after a block, to get the final object that is
    // committed to the database.
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();
    // Confirm that the asset is to be backed by JCOIN.
    check_eq!(
        fixture
            .asset(smartbit)
            .unwrap()
            .bitasset_data(&fixture.db)
            .unwrap()
            .options
            .short_backing_asset,
        jillcoin
    );

    // Fund alice's balance.
    let alice_amount = fixture.asset(jillcoin).unwrap().amount(5000 * jillcoin_unit);
    fixture.issue_uia(alice.id, alice_amount).unwrap();
    require_eq!(
        fixture.get_balance(alice.id, jillcoin),
        5000 * jillcoin_unit
    );
    require_eq!(fixture.get_balance(alice.id, smartbit), 0);

    // Claim any amount of collateral asset fees: this fails, since claiming
    // them is prohibited before the collateral-fee hard fork.
    fixture.trx_clear();
    let mut claim_op = AssetClaimFeesOperation {
        issuer: smartissuer.id,
        amount_to_claim: fixture.asset(jillcoin).unwrap().amount(5 * jillcoin_unit),
        ..AssetClaimFeesOperation::default()
    };
    claim_op.extensions.value.claim_from_asset_id = Some(smartbit);
    fixture
        .trx
        .operations
        .push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.sign(&smartissuer.private_key);
    require_exception_with_text!(
        fixture.push_transaction_with(0),
        "Collateral-denominated fees are not yet active"
    );

    // Propose to claim any amount of collateral asset fees: this fails too.
    let mut cop = ProposalCreateOperation {
        review_period_seconds: Some(86400),
        fee_paying_account: protocol::types::config::TEMP_ACCOUNT,
        ..ProposalCreateOperation::default()
    };
    let buffer_seconds = 60 * 60;
    cop.expiration_time = protocol::core::base::TimePointSec::new(
        fixture.head_block_time().sec_since_epoch()
            + cop.review_period_seconds.unwrap()
            + buffer_seconds,
    );
    cop.proposed_ops
        .push(protocol::core::operations::OpWrapper {
            op: Operation::AssetClaimFees(claim_op.clone()),
        });
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::ProposalCreate(cop));
    require_exception_with_text!(
        fixture.push_transaction_with(0),
        "Collateral-denominated fees are not yet active"
    );

    // Advance to when the collateral fee container is activated.
    fixture
        .generate_blocks_until(hardfork_core_bsip_87_74_collatfee_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.trx_clear();
    fixture.set_expiration();

    // Cause some collateral of JCOIN to be accumulated as collateral fee
    // within the SMARTBIT asset type.
    //
    // HACK: before BSIP74 or BSIP87 are introduced it is not formally
    // possible to accumulate collateral fees, so the accumulation is induced
    // by direct manipulation of the database. No additional blocks may be
    // generated afterwards.
    let accumulation_amount = fixture.asset(jillcoin).unwrap().amount(40 * jillcoin_unit);
    fixture
        .db
        .adjust_balance(alice.id, Asset::new(-(40 * jillcoin_unit), jillcoin))
        .unwrap();
    fixture.db.accumulate_fee(smartbit, &accumulation_amount).unwrap();
    require_eq!(
        fixture.get_balance(alice.id, jillcoin),
        (5000 * jillcoin_unit) - (40 * jillcoin_unit)
    );
    check_eq!(
        accumulated_collateral_fees(&fixture, smartbit),
        accumulation_amount.amount.get()
    );

    // Attempt to change the backing asset: this fails because there are
    // unclaimed collateral fees.
    fixture.trx_clear();
    let mut change_backing_asset_op = AssetUpdateBitassetOperation {
        asset_to_update: smartbit,
        issuer: smartissuer.id,
        ..AssetUpdateBitassetOperation::default()
    };
    change_backing_asset_op.new_options.short_backing_asset = izzycoin;
    fixture
        .trx
        .operations
        .push(Operation::AssetUpdateBitasset(change_backing_asset_op.clone()));
    fixture.sign(&smartissuer.private_key);
    require_exception_with_text!(
        fixture.push_transaction_with(0),
        "Must claim collateral-denominated fees"
    );

    // Attempt to claim a negative amount: positive amounts are required.
    fixture.trx_clear();
    claim_op.amount_to_claim = fixture.asset(jillcoin).unwrap().amount(-9 * jillcoin_unit);
    fixture
        .trx
        .operations
        .push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.sign(&smartissuer.private_key);
    // The C++ FC_ASSERT text is `amount_to_claim.amount > 0`; the protocol
    // crate words the same assertion as `amount_to_claim must be positive`.
    require_exception_with_text!(
        fixture.push_transaction_with(0),
        "amount_to_claim must be positive"
    );

    // Attempt to claim 0: positive amounts are required.
    fixture.trx_clear();
    claim_op.amount_to_claim = fixture.asset(jillcoin).unwrap().amount(0);
    fixture
        .trx
        .operations
        .push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.sign(&smartissuer.private_key);
    require_exception_with_text!(
        fixture.push_transaction_with(0),
        "amount_to_claim must be positive"
    );

    // Attempt to claim an excessive amount: there are not enough collateral
    // fees.
    fixture.trx_clear();
    claim_op.amount_to_claim = Asset::new(
        accumulation_amount.amount.get() + 1,
        jillcoin,
    );
    fixture
        .trx
        .operations
        .push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.sign(&smartissuer.private_key);
    require_exception_with_text!(
        fixture.push_transaction_with(0),
        "Attempt to claim more backing-asset fees"
    );

    // Claim some of the collateral asset fees.
    let part_of_accumulated_fees = accumulation_amount.amount.get() / 4;
    let remainder_accumulated_fees = accumulation_amount.amount.get() - part_of_accumulated_fees;
    check!(part_of_accumulated_fees > 0); // partial claim should be positive
    check!(remainder_accumulated_fees > 0); // planned remainder should be positive
    fixture.trx_clear();
    claim_op.amount_to_claim = Asset::new(part_of_accumulated_fees, jillcoin);
    fixture
        .trx
        .operations
        .push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.sign(&smartissuer.private_key);
    fixture.push_transaction_with(0).unwrap();
    check_eq!(
        accumulated_collateral_fees(&fixture, smartbit),
        remainder_accumulated_fees
    );

    // Claim all the remaining collateral asset fees.
    fixture.trx_clear();
    claim_op.amount_to_claim = Asset::new(remainder_accumulated_fees, jillcoin);
    fixture
        .trx
        .operations
        .push(Operation::AssetClaimFees(claim_op.clone()));
    fixture.sign(&smartissuer.private_key);
    fixture.push_transaction_with(0).unwrap();
    check_eq!(accumulated_collateral_fees(&fixture, smartbit), 0); // 0 remainder

    // Attempt to change the backing asset: this succeeds because no
    // collateral asset fees are waiting to be claimed.
    fixture.trx_clear();
    fixture
        .trx
        .operations
        .push(Operation::AssetUpdateBitasset(change_backing_asset_op));
    fixture.sign(&smartissuer.private_key);
    fixture.push_transaction_with(0).unwrap();

    // Confirm the change to the backing asset.
    check_eq!(
        fixture
            .asset(smartbit)
            .unwrap()
            .bitasset_data(&fixture.db)
            .unwrap()
            .options
            .short_backing_asset,
        izzycoin
    );
}
