//! Port of `tests/tests/bsip48_75_tests.cpp` (BSIP 48: new issuer
//! permissions, precision update and core-exchange-rate skip; BSIP 75: the
//! asset owner sets MCR, ICR and MSSR).
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( bsip48_75_tests, database_fixture )`,
//! so every case builds its own [`DatabaseFixture`] with [`fixture_for`]; the
//! hardfork times are the `chain_core::hardfork` constants.
//!
//! `invalid_flags_in_asset_after_hf2467` sets `hf2467 = true` and `INVOKE`s
//! `invalid_flags_in_asset`, which runs that body on the same fixture
//! instance. The port factors the body into [`pass_invalid_flags_in_asset`],
//! which both tests call with their `hf2467` value, as `bsip85_tests` does for
//! its `INVOKE`.
//!
//! Deliberate differences:
//!
//! - `idump` is a diagnostic that prints an object; it has no assertion and is
//!   omitted.
//! - The protocol port's `types::permissions::PERMISSION_ONLY_MASK` is
//!   `0x6a20`, but the C++ is `0x7820` (`global_settle` |
//!   `disable_mcr/icr/mssr/bsrm_update`), so its `VALID_FLAGS_MASK` is
//!   `0x95df` instead of the C++ `0x87df`. `invalid_flags_in_asset`'s bit
//!   loops use the C++ value as the local [`VALID_FLAGS_MASK_CPP`], so its
//!   assertions are the C++ ones. The protocol crate is outside this port's
//!   scope; the discrepancy is reported with the deliverable.

use fc_base::safe::Safe;
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::asset::asset_ops::{
    AssetCreateOperation, AssetPublishFeedOperation, AssetUpdateBitassetOperation,
    AssetUpdateOperation, BitassetOptions,
};
use protocol::core::base::TimePointSec;
use protocol::core::operations::Operation;
use protocol::core::transaction::ProcessedTransaction;
use protocol::types::config::{
    BLOCKCHAIN_PRECISION, MAX_SHARE_SUPPLY, TEMP_ACCOUNT,
};
use protocol::types::ids::AssetId;
use protocol::types::permissions::{
    IssuerPermissions, ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK,
    ASSET_ISSUER_PERMISSION_MASK, DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
    UIA_ASSET_ISSUER_PERMISSION_MASK, UIA_VALID_FLAGS_MASK,
};

use parity_vectors::database_fixture::{maximum_time, DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check, check_eq, require_eq, require_throw};

use chain_core::asset::{AssetBitassetDataObject, AssetDynamicDataObject};
use chain_core::database::ChainError;
use chain_core::hardfork::{
    hardfork_bsip_48_75_time, hardfork_core_1270_time, hardfork_core_2467_time,
};
use chain_core::market::{CallOrderObject, LimitOrderObject};
use chain_core::prelude::AbstractObject;

use crate::helpers::{
    borrow, create_sell_order, create_uia, propose, publish_feed, try_borrow, try_propose,
    update_feed_producers,
};
use crate::test_setup::fixture_for;

/// `VALID_FLAGS_MASK` of the C++: `ASSET_ISSUER_PERMISSION_MASK &
/// ~PERMISSION_ONLY_MASK` with `PERMISSION_ONLY_MASK = global_settle |
/// disable_mcr_update | disable_icr_update | disable_mssr_update |
/// disable_bsrm_update = 0x7820`.
///
/// The protocol port defines `PERMISSION_ONLY_MASK` as `0x6a20` (it has
/// `lock_max_supply` instead of `disable_icr_update`), so its
/// `VALID_FLAGS_MASK` is `0x95df`. The C++ value is used here so the bit loops
/// of `invalid_flags_in_asset` try exactly the C++ bits.
const VALID_FLAGS_MASK_CPP: u16 = 0x87df;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `asset_id(db).options`.
fn options(fixture: &DatabaseFixture, id: AssetId) -> protocol::asset::asset_ops::AssetOptions {
    fixture.asset(id).unwrap().options.clone()
}

/// `asset_id(db).bitasset_data(db).options`.
fn bitasset_options(fixture: &DatabaseFixture, id: AssetId) -> BitassetOptions {
    fixture
        .asset(id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .options
        .clone()
}

/// `asset_id(db).bitasset_data(db)`.
fn bitasset_data(fixture: &DatabaseFixture, id: AssetId) -> AssetBitassetDataObject {
    fixture
        .asset(id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone()
}

/// `asset_id(db).dynamic_data(db)`.
fn dynamic_data(fixture: &DatabaseFixture, id: AssetId) -> AssetDynamicDataObject {
    fixture
        .asset(id)
        .unwrap()
        .dynamic_data(&fixture.db)
        .unwrap()
        .clone()
}

/// `PUSH_TX(db, trx, ~0)`: push one operation with every check skipped, and
/// verify the supplies after a success as the fixture macro does.
fn push_op(
    fixture: &mut DatabaseFixture,
    op: Operation,
) -> Result<ProcessedTransaction, ChainError> {
    fixture.trx.operations = vec![op];
    let result = fixture.push_transaction();
    if result.is_ok() {
        fixture.verify_asset_supplies().unwrap();
    }
    result
}

/// `bsip48_75_tests/bsip48_75_hardfork_protection_test`: before the BSIP
/// 48/75 hard fork the new issuer permissions and the BSIP 48/75 extensions
/// are rejected by the asset create, update, bitasset update and feed publish
/// evaluators, in transactions and in proposals, while the operations without
/// them go through.
#[test]
fn bsip48_75_hardfork_protection_test() {
    let mut fixture = fixture_for("bsip48_75_hardfork_protection_test", "bsip48_75_tests");

    // Proceeds to a recent hard fork
    fixture
        .generate_blocks_until(hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, sam, feeder);

    let init_amount = 10_000_000 * BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(feeder.id, core(init_amount)).unwrap();

    let bitmask = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
    let uiamask = DEFAULT_UIA_ASSET_ISSUER_PERMISSION;

    // high bits are set
    let bitflag = !IssuerPermissions::GLOBAL_SETTLE & !IssuerPermissions::COMMITTEE_FED_ASSET;
    // high bits are set
    let uiaflag = !(bitmask ^ uiamask);

    let mut ops: Vec<Operation> = Vec::new();

    // Testing asset_create_operation
    let mut acop = AssetCreateOperation {
        issuer: sam.id,
        symbol: "SAMCOIN".to_string(),
        precision: 2,
        ..AssetCreateOperation::default()
    };
    acop.common_options.core_exchange_rate =
        Price::new(Asset::new(1, AssetId::new(1).unwrap()), core(1));
    acop.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    acop.common_options.market_fee_percent = 100;
    acop.common_options.flags = uiaflag;
    acop.common_options.issuer_permissions = uiamask;

    {
        let mut op = acop.clone();

        // Unable to set new permission bits
        op.common_options.issuer_permissions = uiamask | IssuerPermissions::LOCK_MAX_SUPPLY;
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));

        op.common_options.issuer_permissions = uiamask | IssuerPermissions::DISABLE_NEW_SUPPLY;
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));

        op.bitasset_opts = Some(BitassetOptions::default());
        op.bitasset_opts.as_mut().unwrap().minimum_feeds = 3;
        op.common_options.flags = bitflag;

        op.common_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_MCR_UPDATE;
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));

        op.common_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_ICR_UPDATE;
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));

        op.common_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_MSSR_UPDATE;
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));

        op.common_options.issuer_permissions = bitmask;

        // Unable to set new extensions in bitasset options
        op.bitasset_opts
            .as_mut()
            .unwrap()
            .extensions
            .value
            .maintenance_collateral_ratio = Some(1500);
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));
        op.bitasset_opts
            .as_mut()
            .unwrap()
            .extensions
            .value
            .maintenance_collateral_ratio = None;

        op.bitasset_opts
            .as_mut()
            .unwrap()
            .extensions
            .value
            .maximum_short_squeeze_ratio = Some(1500);
        require_throw!(push_op(&mut fixture, Operation::AssetCreate(op.clone())));
        ops.push(Operation::AssetCreate(op.clone()));
        op.bitasset_opts
            .as_mut()
            .unwrap()
            .extensions
            .value
            .maximum_short_squeeze_ratio = None;

        acop = op;
    }

    // Able to create asset without new data
    let ptx = push_op(&mut fixture, Operation::AssetCreate(acop.clone())).unwrap();
    let samcoin_id = AssetId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(ptx.operation_results[0].clone())
            .unwrap(),
    )
    .unwrap();

    check_eq!(options(&fixture, samcoin_id).market_fee_percent, 100);
    check_eq!(bitasset_options(&fixture, samcoin_id).minimum_feeds, 3);

    // Unable to propose the invalid operations
    for op in &ops {
        require_throw!(try_propose(&mut fixture, op.clone(), TEMP_ACCOUNT));
    }
    ops.clear();
    // Able to propose the good operation
    propose(&mut fixture, Operation::AssetCreate(acop.clone()), TEMP_ACCOUNT);

    // Testing asset_update_operation
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: samcoin_id,
        new_options: options(&fixture, samcoin_id),
        ..AssetUpdateOperation::default()
    };

    {
        let mut op = auop.clone();
        op.new_options.market_fee_percent = 200;
        op.new_options.flags &= !IssuerPermissions::WITNESS_FED_ASSET;

        // Unable to set new permission bits
        op.new_options.issuer_permissions = bitmask | IssuerPermissions::LOCK_MAX_SUPPLY;
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));

        op.new_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_NEW_SUPPLY;
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));

        op.new_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_MCR_UPDATE;
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));

        op.new_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_ICR_UPDATE;
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));

        op.new_options.issuer_permissions = bitmask | IssuerPermissions::DISABLE_MSSR_UPDATE;
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));

        op.new_options.issuer_permissions = bitmask;

        // Unable to set new extensions
        op.extensions.value.new_precision = Some(8);
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));
        op.extensions.value.new_precision = None;

        op.extensions.value.skip_core_exchange_rate = Some(true);
        require_throw!(push_op(&mut fixture, Operation::AssetUpdate(op.clone())));
        ops.push(Operation::AssetUpdate(op.clone()));
        op.extensions.value.skip_core_exchange_rate = None;

        auop = op;
    }

    // Able to update asset without new data
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check_eq!(options(&fixture, samcoin_id).market_fee_percent, 200);

    // Unable to propose the invalid operations
    for op in &ops {
        require_throw!(try_propose(&mut fixture, op.clone(), TEMP_ACCOUNT));
    }
    ops.clear();
    // Able to propose the good operation
    propose(&mut fixture, Operation::AssetUpdate(auop.clone()), TEMP_ACCOUNT);

    // Testing asset_update_bitasset_operation
    let mut aubop = AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: samcoin_id,
        new_options: bitasset_options(&fixture, samcoin_id),
        ..AssetUpdateBitassetOperation::default()
    };

    {
        let mut op = aubop.clone();
        op.new_options.minimum_feeds = 1;

        // Unable to set new extensions
        op.new_options
            .extensions
            .value
            .maintenance_collateral_ratio = Some(1500);
        require_throw!(push_op(
            &mut fixture,
            Operation::AssetUpdateBitasset(op.clone())
        ));
        ops.push(Operation::AssetUpdateBitasset(op.clone()));
        op.new_options
            .extensions
            .value
            .maintenance_collateral_ratio = None;

        op.new_options
            .extensions
            .value
            .maximum_short_squeeze_ratio = Some(1500);
        require_throw!(push_op(
            &mut fixture,
            Operation::AssetUpdateBitasset(op.clone())
        ));
        ops.push(Operation::AssetUpdateBitasset(op.clone()));
        op.new_options
            .extensions
            .value
            .maximum_short_squeeze_ratio = None;

        aubop = op;
    }

    // Able to update bitasset without new data
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    check_eq!(bitasset_options(&fixture, samcoin_id).minimum_feeds, 1);

    // Unable to propose the invalid operations
    for op in &ops {
        require_throw!(try_propose(&mut fixture, op.clone(), TEMP_ACCOUNT));
    }
    ops.clear();
    // Able to propose the good operation
    propose(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone()),
        TEMP_ACCOUNT,
    );

    // Testing asset_publish_feed_operation
    update_feed_producers(&mut fixture, samcoin_id, &[feeder.id]);

    let mut f = PriceFeed::default();
    f.settlement_price = Price::new(Asset::new(1, samcoin_id), core(1));
    f.core_exchange_rate = Price::new(Asset::new(1, samcoin_id), core(1));
    f.maintenance_collateral_ratio = 1850;

    let mut apfop = AssetPublishFeedOperation {
        publisher: feeder.id,
        asset_id: samcoin_id,
        feed: f,
        ..AssetPublishFeedOperation::default()
    };

    {
        let mut op = apfop.clone();

        // Unable to set new extensions
        op.extensions.value.initial_collateral_ratio = Some(1500);
        require_throw!(push_op(
            &mut fixture,
            Operation::AssetPublishFeed(op.clone())
        ));
        ops.push(Operation::AssetPublishFeed(op.clone()));
        op.extensions.value.initial_collateral_ratio = None;

        apfop = op;
    }

    // Able to publish feed without new data
    push_op(&mut fixture, Operation::AssetPublishFeed(apfop.clone())).unwrap();

    check_eq!(
        bitasset_data(&fixture, samcoin_id)
            .current_feed
            .initial_collateral_ratio,
        f.maintenance_collateral_ratio
    );

    // Unable to propose the invalid operations
    for op in &ops {
        require_throw!(try_propose(&mut fixture, op.clone(), TEMP_ACCOUNT));
    }
    ops.clear();
    // Able to propose the good operation
    propose(
        &mut fixture,
        Operation::AssetPublishFeed(apfop.clone()),
        TEMP_ACCOUNT,
    );

    // Check what we have now: the C++ `idump((samcoin))` and
    // `idump((samcoin.bitasset_data(db)))` only print the objects.
    fixture.generate_block();
}

/// `bsip48_75_tests/prediction_market_global_settle_permission`: a prediction
/// market's `global_settle` permission can be disabled, but not reinstated
/// while it has supply; after the BSIP 48/75 hard fork it must be reinstated
/// before any other update.
#[test]
fn prediction_market_global_settle_permission() {
    let mut fixture =
        fixture_for("prediction_market_global_settle_permission", "bsip48_75_tests");

    // Proceeds to a recent hard fork
    fixture
        .generate_blocks_until(hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, sam);

    let init_amount = 10_000_000 * BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();

    // create a prediction market
    let pm_id = fixture
        .create_prediction_market(
            "PDM",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            5,
            AssetId::default(),
        )
        .unwrap();

    check!(fixture.asset(pm_id).unwrap().can_global_settle());

    // disable global_settle permission
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: pm_id,
        new_options: options(&fixture, pm_id),
        ..AssetUpdateOperation::default()
    };
    auop.new_options.issuer_permissions &= !IssuerPermissions::GLOBAL_SETTLE;

    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(pm_id).unwrap().can_global_settle());

    // create some supply
    let _call = borrow(&mut fixture, sam.id, Asset::new(100, pm_id), core(100));
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 100);

    // try to enable global_settle again, should fail
    auop.new_options.issuer_permissions |= IssuerPermissions::GLOBAL_SETTLE;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    check!(!fixture.asset(pm_id).unwrap().can_global_settle());

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 100);
    check!(!fixture.asset(pm_id).unwrap().can_global_settle());

    // try to update the asset without enabling global_settle permission, should fail
    auop.new_options.issuer_permissions &= !IssuerPermissions::GLOBAL_SETTLE;
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    check!(!fixture.asset(pm_id).unwrap().can_global_settle());

    // try to enable global_settle again, should succeed
    auop.new_options.issuer_permissions |= IssuerPermissions::GLOBAL_SETTLE;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(pm_id).unwrap().can_global_settle());
}

/// `bsip48_75_tests/update_max_supply`: the `lock_max_supply` flag and
/// permission gate max-supply updates, and after BSIP 48/75 the max supply may
/// not drop below the current supply.
#[test]
fn update_max_supply() {
    let mut fixture = fixture_for("update_max_supply", "bsip48_75_tests");

    // Proceeds to a recent hard fork
    fixture
        .generate_blocks_until(hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, sam);

    // create a UIA
    let uia_id = create_uia(
        &mut fixture,
        "UIATEST",
        sam.id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    // issue some to Sam
    fixture
        .issue_uia(
            sam.id,
            fixture
                .asset(uia_id)
                .unwrap()
                .amount(MAX_SHARE_SUPPLY - 100),
        )
        .unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    check_eq!(options(&fixture, uia_id).max_supply.get(), MAX_SHARE_SUPPLY);
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // update max supply to a smaller number
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: uia_id,
        new_options: options(&fixture, uia_id),
        ..AssetUpdateOperation::default()
    };
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 101);

    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply < current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 101
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        options(&fixture, uia_id).max_supply.get() + 1
    );
    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());

    // able to set max supply to be equal to current supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply == current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 100
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // no longer able to set max supply to a number smaller than current supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply == current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 100
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // increase max supply again
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 2);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // decrease max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // update flag to disable updating of max supply
    auop.new_options.flags |= IssuerPermissions::LOCK_MAX_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // unable to update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // update flag to enable updating of max supply
    auop.new_options.flags &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // able to update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // update flag to disable updating of max supply
    auop.new_options.flags |= IssuerPermissions::LOCK_MAX_SUPPLY;
    // update permission to disable updating of lock_max_supply flag
    auop.new_options.issuer_permissions |= IssuerPermissions::LOCK_MAX_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // Able to propose the operation
    propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT,
    );

    // unable to reinstall the permission
    auop.new_options.issuer_permissions &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.issuer_permissions |= IssuerPermissions::LOCK_MAX_SUPPLY;

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // unable to update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // unable to enable the lock_max_supply flag
    auop.new_options.flags &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.flags |= IssuerPermissions::LOCK_MAX_SUPPLY;

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(
        dynamic_data(&fixture, uia_id).current_supply,
        MAX_SHARE_SUPPLY - 100
    );

    // able to update other parameters
    let old_market_fee_percent = auop.new_options.market_fee_percent;
    check_eq!(
        options(&fixture, uia_id).market_fee_percent,
        old_market_fee_percent
    );

    auop.new_options.market_fee_percent = 120u16;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check_eq!(options(&fixture, uia_id).market_fee_percent, 120u16);

    // reserve all supply
    fixture
        .reserve_asset(
            sam.id,
            fixture
                .asset(uia_id)
                .unwrap()
                .amount(MAX_SHARE_SUPPLY - 100),
        )
        .unwrap();

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // still unable to update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // still unable to enable the lock_max_supply flag
    auop.new_options.flags &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.flags |= IssuerPermissions::LOCK_MAX_SUPPLY;

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // able to reinstall the permission and do it
    auop.new_options.issuer_permissions &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // still unable to update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() + 1);

    check!(!fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // now able to enable the lock_max_supply flag
    auop.new_options.flags &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 98
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // issue some
    fixture
        .issue_uia(sam.id, fixture.asset(uia_id).unwrap().amount(100))
        .unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // update permission to disable updating of lock_max_supply flag
    auop.new_options.issuer_permissions |= IssuerPermissions::LOCK_MAX_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    // still can update max supply
    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // unable to reinstall the permission
    auop.new_options.issuer_permissions &= !IssuerPermissions::LOCK_MAX_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.issuer_permissions |= IssuerPermissions::LOCK_MAX_SUPPLY;

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 99
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // update max supply
    auop.new_options.max_supply = Safe::new(auop.new_options.max_supply.get() - 1);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_update_max_supply());
    // max_supply > current_supply
    check_eq!(
        options(&fixture, uia_id).max_supply.get(),
        MAX_SHARE_SUPPLY - 100
    );
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    fixture.generate_block();
}

/// `bsip48_75_tests/disable_new_supply_uia`: the `disable_new_supply` flag
/// stops issuing, and its permission can not be reinstated while supply is
/// non-zero.
#[test]
fn disable_new_supply_uia() {
    let mut fixture = fixture_for("disable_new_supply_uia", "bsip48_75_tests");

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam);

    // create a UIA
    let uia_id = create_uia(
        &mut fixture,
        "UIATEST",
        sam.id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    check!(fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // issue some to Sam
    fixture
        .issue_uia(sam.id, fixture.asset(uia_id).unwrap().amount(100))
        .unwrap();

    check!(fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // prepare to update
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: uia_id,
        new_options: options(&fixture, uia_id),
        ..AssetUpdateOperation::default()
    };

    // update flag to disable creation of new supply
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // unable to issue more coins
    require_throw!(fixture.issue_uia(
        sam.id,
        fixture.asset(uia_id).unwrap().amount(100)
    ));

    check!(!fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // update flag to enable creation of new supply
    auop.new_options.flags &= !IssuerPermissions::DISABLE_NEW_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // issue some to Sam
    fixture
        .issue_uia(sam.id, fixture.asset(uia_id).unwrap().amount(100))
        .unwrap();

    check!(fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 200);

    // update flag to disable creation of new supply
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    // update permission to disable updating of disable_new_supply flag
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 200);

    // Able to propose the operation
    propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT,
    );

    // unable to reinstall the permission
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_NEW_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_NEW_SUPPLY;

    check!(!fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 200);

    // unable to issue more coins
    require_throw!(fixture.issue_uia(
        sam.id,
        fixture.asset(uia_id).unwrap().amount(100)
    ));

    check!(!fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 200);

    // unable to enable the disable_new_supply flag
    auop.new_options.flags &= !IssuerPermissions::DISABLE_NEW_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;

    check!(!fixture.asset(uia_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 200);

    fixture.generate_block();
}

/// `bsip48_75_tests/disable_new_supply_pm`: same as
/// [`disable_new_supply_uia`] for a prediction market's borrowing.
#[test]
fn disable_new_supply_pm() {
    let mut fixture = fixture_for("disable_new_supply_pm", "bsip48_75_tests");

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam);

    fixture.fund(sam.id, core(10000)).unwrap();

    // create a PM
    let pm_id = fixture
        .create_prediction_market(
            "PDM",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            5,
            AssetId::default(),
        )
        .unwrap();

    check!(fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 0);

    // Sam borrow some
    let _call = borrow(&mut fixture, sam.id, Asset::new(100, pm_id), core(100));

    check!(fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 100);

    // prepare to update
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: pm_id,
        new_options: options(&fixture, pm_id),
        ..AssetUpdateOperation::default()
    };

    // update flag to disable creation of new supply
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 100);

    // unable to borrow more
    require_throw!(try_borrow(
        &mut fixture,
        sam.id,
        Asset::new(100, pm_id),
        core(100)
    ));

    check!(!fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 100);

    // update flag to enable creation of new supply
    auop.new_options.flags &= !IssuerPermissions::DISABLE_NEW_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 100);

    // Sam borrow some
    let _call = borrow(&mut fixture, sam.id, Asset::new(100, pm_id), core(100));

    check!(fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 200);

    // update flag to disable creation of new supply
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    // update permission to disable updating of disable_new_supply flag
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 200);

    // Able to propose the operation
    propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT,
    );

    // unable to reinstall the permission
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_NEW_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_NEW_SUPPLY;

    check!(!fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 200);

    // unable to borrow more coins
    require_throw!(try_borrow(
        &mut fixture,
        sam.id,
        Asset::new(100, pm_id),
        core(100)
    ));

    check!(!fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 200);

    // unable to enable the disable_new_supply flag
    auop.new_options.flags &= !IssuerPermissions::DISABLE_NEW_SUPPLY;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;

    check!(!fixture.asset(pm_id).unwrap().can_create_new_supply());
    check_eq!(dynamic_data(&fixture, pm_id).current_supply, 200);

    fixture.generate_block();
}

/// `bsip48_75_tests/skip_core_exchange_rate`: with
/// `skip_core_exchange_rate = true` the CER of an update is ignored; `false`
/// is rejected (and can't be proposed).
#[test]
fn skip_core_exchange_rate() {
    let mut fixture = fixture_for("skip_core_exchange_rate", "bsip48_75_tests");

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam);

    // create a UIA
    let uia_id = create_uia(
        &mut fixture,
        "UIATEST",
        sam.id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    check!(options(&fixture, uia_id).core_exchange_rate
        == Price::new(Asset::new(1, uia_id), core(1)));

    // prepare to update
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: uia_id,
        new_options: options(&fixture, uia_id),
        ..AssetUpdateOperation::default()
    };

    // update CER
    auop.new_options.core_exchange_rate = Price::new(Asset::new(2, uia_id), core(1));
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    // CER changed
    check!(options(&fixture, uia_id).core_exchange_rate
        == Price::new(Asset::new(2, uia_id), core(1)));

    // save value for later check
    let old_market_fee_percent = auop.new_options.market_fee_percent;
    check_eq!(
        options(&fixture, uia_id).market_fee_percent,
        old_market_fee_percent
    );

    // set skip_core_exchange_rate to false, should fail
    auop.new_options.core_exchange_rate = Price::new(Asset::new(3, uia_id), core(1));
    auop.extensions.value.skip_core_exchange_rate = Some(false);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    // unable to propose either
    require_throw!(try_propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT
    ));

    // CER didn't change
    check!(options(&fixture, uia_id).core_exchange_rate
        == Price::new(Asset::new(2, uia_id), core(1)));

    // skip updating CER
    auop.extensions.value.skip_core_exchange_rate = Some(true);
    auop.new_options.market_fee_percent = 120u16;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    // CER didn't change
    check!(options(&fixture, uia_id).core_exchange_rate
        == Price::new(Asset::new(2, uia_id), core(1)));
    // market_fee_percent changed
    check_eq!(options(&fixture, uia_id).market_fee_percent, 120u16);

    // Able to propose the operation
    propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT,
    );

    fixture.generate_block();
}

/// `bsip48_75_tests/update_asset_precision`: precision updates are rejected
/// for prediction markets, unchanged or out-of-range values, non-zero supply
/// and an asset that backs another one.
#[test]
fn update_asset_precision() {
    let mut fixture = fixture_for("update_asset_precision", "bsip48_75_tests");

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam);

    // create a prediction market
    let pm_id = fixture
        .create_prediction_market(
            "PDM",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            5,
            AssetId::default(),
        )
        .unwrap();

    check_eq!(fixture.asset(pm_id).unwrap().precision, 5);

    // prepare to update
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: pm_id,
        new_options: options(&fixture, pm_id),
        ..AssetUpdateOperation::default()
    };

    // Unable to update precision of a PM
    auop.extensions.value.new_precision = Some(4);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    check_eq!(fixture.asset(pm_id).unwrap().precision, 5);

    // Able to propose the operation
    propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT,
    );

    // create a UIA
    let uia_id = create_uia(
        &mut fixture,
        "UIATEST",
        sam.id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    check_eq!(fixture.asset(uia_id).unwrap().precision, 2);

    // try to set new precision to be the same as the old precision, will fail
    auop.asset_to_update = uia_id;
    auop.new_options = options(&fixture, uia_id);
    auop.extensions.value.new_precision = Some(2);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    check_eq!(fixture.asset(uia_id).unwrap().precision, 2);

    // try to set new precision to a number which is too big, will fail
    auop.asset_to_update = uia_id;
    auop.new_options = options(&fixture, uia_id);
    auop.extensions.value.new_precision = Some(13);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    // Unable to propose either
    require_throw!(try_propose(
        &mut fixture,
        Operation::AssetUpdate(auop.clone()),
        TEMP_ACCOUNT
    ));

    check_eq!(fixture.asset(uia_id).unwrap().precision, 2);

    // update precision to a valid number, should succeed
    auop.extensions.value.new_precision = Some(3);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check_eq!(fixture.asset(uia_id).unwrap().precision, 3);

    // create some supply
    fixture.issue_uia(sam.id, Asset::new(100, uia_id)).unwrap();

    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 100);

    // try to update precision, will fail
    auop.extensions.value.new_precision = Some(4);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    check_eq!(fixture.asset(uia_id).unwrap().precision, 3);

    // destroy all supply
    fixture
        .reserve_asset(sam.id, Asset::new(100, uia_id))
        .unwrap();

    check_eq!(dynamic_data(&fixture, uia_id).current_supply, 0);

    // update precision, should succeed
    auop.extensions.value.new_precision = Some(4);
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check_eq!(fixture.asset(uia_id).unwrap().precision, 4);

    // create a MPA which is backed by the UIA
    let mpa_id = fixture
        .create_bitasset(
            "TESTBIT",
            sam.id,
            10,
            IssuerPermissions::CHARGE_MARKET_FEE,
            3,
            uia_id,
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    check!(bitasset_options(&fixture, mpa_id).short_backing_asset == uia_id);

    // try to update precision of the UIA, will fail
    auop.extensions.value.new_precision = Some(3);
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    check_eq!(fixture.asset(uia_id).unwrap().precision, 4);

    fixture.generate_block();
}

/// `bsip48_75_tests/asset_owner_permissions_update_icr_mcr_mssr`: the asset
/// owner may set ICR, MCR and MSSR only while the matching issuer permission
/// is enabled, and can't reinstate a permission once supply exists.
#[test]
fn asset_owner_permissions_update_icr_mcr_mssr() {
    let mut fixture =
        fixture_for("asset_owner_permissions_update_icr_mcr_mssr", "bsip48_75_tests");

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam, feeder);

    let init_amount = 10_000_000 * BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(feeder.id, core(init_amount)).unwrap();

    // create a MPA with a zero market_fee_percent
    let mpa_id = fixture
        .create_bitasset(
            "TESTBIT",
            sam.id,
            0,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    check!(fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .initial_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maintenance_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maximum_short_squeeze_ratio
        .is_none());

    // add a price feed publisher and publish a feed
    update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

    let mut f = PriceFeed::default();
    f.settlement_price = Price::new(Asset::new(1, mpa_id), core(1));
    f.core_exchange_rate = Price::new(Asset::new(1, mpa_id), core(1));
    f.maintenance_collateral_ratio = 1850;
    f.maximum_short_squeeze_ratio = 1250;

    let mut feed_icr: u16 = 1900;

    publish_feed(&mut fixture, mpa_id, feeder.id, &f, Some(feed_icr));

    let mut current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(
        current_feed.maintenance_collateral_ratio,
        f.maintenance_collateral_ratio
    );
    check_eq!(
        current_feed.maximum_short_squeeze_ratio,
        f.maximum_short_squeeze_ratio
    );
    check_eq!(current_feed.initial_collateral_ratio, feed_icr);

    // disable owner's permission to update icr
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: mpa_id,
        new_options: options(&fixture, mpa_id),
        ..AssetUpdateOperation::default()
    };
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_ICR_UPDATE;

    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can not update icr
    let mut aubop = AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: mpa_id,
        new_options: bitasset_options(&fixture, mpa_id),
        ..AssetUpdateBitassetOperation::default()
    };
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1950);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = None;

    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .initial_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maintenance_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maximum_short_squeeze_ratio
        .is_none());

    // disable owner's permission to update mcr
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_ICR_UPDATE;
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_MCR_UPDATE;

    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can not update mcr
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1650);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = None;

    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .initial_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maintenance_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maximum_short_squeeze_ratio
        .is_none());

    // disable owner's permission to update mssr
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_MCR_UPDATE;
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_MSSR_UPDATE;

    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can not update mssr
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1150);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = None;

    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .initial_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maintenance_collateral_ratio
        .is_none());
    check!(bitasset_options(&fixture, mpa_id)
        .extensions
        .value
        .maximum_short_squeeze_ratio
        .is_none());

    // enable owner's permission to update mssr
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_MSSR_UPDATE;

    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can update the ratios
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1950);
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1650);
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1150);
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .initial_collateral_ratio,
        Some(1950)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maintenance_collateral_ratio,
        Some(1650)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maximum_short_squeeze_ratio,
        Some(1150)
    );

    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 1650);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1150);
    check_eq!(current_feed.initial_collateral_ratio, 1950);

    // check the ratios' valid range
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1000);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(32001);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1950);

    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1000);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(32001);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1650);

    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1000);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(32001);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1150);

    // Sam borrow some
    let _call = borrow(&mut fixture, sam.id, Asset::new(1000, mpa_id), core(2000));

    // disable owner's permission to update icr
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_ICR_UPDATE;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can not update icr
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1960);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));

    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = None;
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));

    // able to update other ratios
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1950);
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1600);
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1100);
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .initial_collateral_ratio,
        Some(1950)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maintenance_collateral_ratio,
        Some(1600)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maximum_short_squeeze_ratio,
        Some(1100)
    );

    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 1600);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1100);
    check_eq!(current_feed.initial_collateral_ratio, 1950);

    // unable to enable the permission to update icr
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_ICR_UPDATE;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_ICR_UPDATE;

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // disable owner's permission to update mcr
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_MCR_UPDATE;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can not update mcr
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1660);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));

    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = None;
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));

    // able to update other params that still has permission E.G. mssr
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1950);
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1600);
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1010);
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .initial_collateral_ratio,
        Some(1950)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maintenance_collateral_ratio,
        Some(1600)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maximum_short_squeeze_ratio,
        Some(1010)
    );

    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 1600);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1010);
    check_eq!(current_feed.initial_collateral_ratio, 1950);

    // unable to enable the permission to update mcr
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_MCR_UPDATE;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_MCR_UPDATE;

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // disable owner's permission to update mssr
    auop.new_options.issuer_permissions |= IssuerPermissions::DISABLE_MSSR_UPDATE;
    push_op(&mut fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // check that owner can not update mssr
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1020);
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));

    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = None;
    require_throw!(push_op(
        &mut fixture,
        Operation::AssetUpdateBitasset(aubop.clone())
    ));

    // able to update other params that still has permission E.G. force_settlement_delay_sec
    aubop
        .new_options
        .extensions
        .value
        .initial_collateral_ratio = Some(1950);
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(1600);
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1010);
    aubop.new_options.force_settlement_delay_sec += 1;
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    require_eq!(
        bitasset_options(&fixture, mpa_id).force_settlement_delay_sec,
        aubop.new_options.force_settlement_delay_sec
    );

    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .initial_collateral_ratio,
        Some(1950)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maintenance_collateral_ratio,
        Some(1600)
    );
    require_eq!(
        bitasset_options(&fixture, mpa_id)
            .extensions
            .value
            .maximum_short_squeeze_ratio,
        Some(1010)
    );

    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 1600);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1010);
    check_eq!(current_feed.initial_collateral_ratio, 1950);

    // unable to enable the permission to update mssr
    auop.new_options.issuer_permissions &= !IssuerPermissions::DISABLE_MSSR_UPDATE;
    require_throw!(push_op(&mut fixture, Operation::AssetUpdate(auop.clone())));

    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_icr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mcr());
    check!(!fixture.asset(mpa_id).unwrap().can_owner_update_mssr());

    // publish a new feed
    f.settlement_price = Price::new(Asset::new(2, mpa_id), core(1));
    f.core_exchange_rate = Price::new(Asset::new(3, mpa_id), core(1));
    f.maintenance_collateral_ratio = 1830;
    f.maximum_short_squeeze_ratio = 1230;

    feed_icr = 1930;

    publish_feed(&mut fixture, mpa_id, feeder.id, &f, Some(feed_icr));

    // the values set by the asset owner still take effect
    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 1600);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1010);
    check_eq!(current_feed.initial_collateral_ratio, 1950);

    fixture.generate_block();
}

/// `bsip48_75_tests/asset_owner_update_mcr_mssr`: raising the owner-set MCR
/// and lowering the MSSR margin-calls the borrower and fills the sell orders
/// at the new margin-call prices.
#[test]
fn asset_owner_update_mcr_mssr() {
    let mut fixture = fixture_for("asset_owner_update_mcr_mssr", "bsip48_75_tests");

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam, feeder, borrower, seller);

    let init_amount = 10_000_000 * BLOCKCHAIN_PRECISION as i64;
    for account in [sam.id, feeder.id, borrower.id, seller.id] {
        fixture.fund(account, core(init_amount)).unwrap();
    }

    // create a MPA with a zero market_fee_percent
    let mpa_id = fixture
        .create_bitasset(
            "TESTBIT",
            sam.id,
            0,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let core_id = AssetId::default();

    // add a price feed publisher and publish a feed
    update_feed_producers(&mut fixture, mpa_id, &[feeder.id]);

    let mut f = PriceFeed::default();
    f.settlement_price = Price::new(Asset::new(1, mpa_id), core(1));
    f.core_exchange_rate = Price::new(Asset::new(1, mpa_id), core(1));
    f.maintenance_collateral_ratio = 1850;
    f.maximum_short_squeeze_ratio = 1250;

    let feed_icr: u16 = 1900;

    publish_feed(&mut fixture, mpa_id, feeder.id, &f, Some(feed_icr));

    let mut current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(
        current_feed.maintenance_collateral_ratio,
        f.maintenance_collateral_ratio
    );
    check_eq!(
        current_feed.maximum_short_squeeze_ratio,
        f.maximum_short_squeeze_ratio
    );
    check_eq!(current_feed.initial_collateral_ratio, feed_icr);

    // borrower borrows some and sends to seller
    let call_ptr = borrow(&mut fixture, borrower.id, Asset::new(1000, mpa_id), core(2000))
        .expect("the borrow leaves a call order");
    let call_id = call_ptr.get_id();
    check_eq!(fixture.db.get::<CallOrderObject>(call_id.to_object_id()).unwrap().debt, 1000);
    check_eq!(
        fixture
            .db
            .get::<CallOrderObject>(call_id.to_object_id())
            .unwrap()
            .collateral,
        2000
    );

    check_eq!(fixture.get_balance(borrower.id, mpa_id), 1000);
    check_eq!(fixture.get_balance(borrower.id, core_id), init_amount - 2000);
    check_eq!(fixture.get_balance(seller.id, mpa_id), 0);
    check_eq!(fixture.get_balance(seller.id, core_id), init_amount);

    fixture
        .transfer(borrower.id, seller.id, Asset::new(1000, mpa_id))
        .unwrap();

    check_eq!(fixture.get_balance(borrower.id, mpa_id), 0);
    check_eq!(fixture.get_balance(borrower.id, core_id), init_amount - 2000);
    check_eq!(fixture.get_balance(seller.id, mpa_id), 1000);
    check_eq!(fixture.get_balance(seller.id, core_id), init_amount);

    // seller places orders
    let order1_ptr = create_sell_order(
        &mut fixture,
        seller.id,
        Asset::new(100, mpa_id),
        core(105),
        maximum_time(),
        Price::unit_price(AssetId::default()),
    )
    .expect("order1 is not filled yet");
    let order1_id = protocol::types::ids::LimitOrderId::from_object_id(order1_ptr).unwrap();
    check_eq!(
        fixture
            .db
            .get::<LimitOrderObject>(order1_id.to_object_id())
            .unwrap()
            .for_sale,
        100
    );
    check_eq!(
        fixture
            .db
            .get::<LimitOrderObject>(order1_id.to_object_id())
            .unwrap()
            .amount_to_receive()
            .amount
            .get(),
        105
    );

    let order2_ptr = create_sell_order(
        &mut fixture,
        seller.id,
        Asset::new(100, mpa_id),
        core(115),
        maximum_time(),
        Price::unit_price(AssetId::default()),
    )
    .expect("order2 is not filled yet");
    let order2_id = protocol::types::ids::LimitOrderId::from_object_id(order2_ptr).unwrap();
    check_eq!(
        fixture
            .db
            .get::<LimitOrderObject>(order2_id.to_object_id())
            .unwrap()
            .for_sale,
        100
    );
    check_eq!(
        fixture
            .db
            .get::<LimitOrderObject>(order2_id.to_object_id())
            .unwrap()
            .amount_to_receive()
            .amount
            .get(),
        115
    );

    check_eq!(fixture.db.get::<CallOrderObject>(call_id.to_object_id()).unwrap().debt, 1000);
    check_eq!(
        fixture
            .db
            .get::<CallOrderObject>(call_id.to_object_id())
            .unwrap()
            .collateral,
        2000
    );
    check_eq!(fixture.get_balance(borrower.id, mpa_id), 0);
    check_eq!(fixture.get_balance(borrower.id, core_id), init_amount - 2000);
    check_eq!(fixture.get_balance(seller.id, mpa_id), 800);
    check_eq!(fixture.get_balance(seller.id, core_id), init_amount);

    // asset owner updates MCR and MSSR
    let mut aubop = AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: mpa_id,
        new_options: bitasset_options(&fixture, mpa_id),
        ..AssetUpdateBitassetOperation::default()
    };
    aubop
        .new_options
        .extensions
        .value
        .maintenance_collateral_ratio = Some(3000);
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1100);
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 3000);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1100);
    check_eq!(current_feed.initial_collateral_ratio, feed_icr);

    // borrower should get margin called
    check!(fixture
        .db
        .find::<CallOrderObject>(call_id.to_object_id())
        .unwrap()
        .is_some());
    check_eq!(fixture.db.get::<CallOrderObject>(call_id.to_object_id()).unwrap().debt, 900);
    check_eq!(
        fixture
            .db
            .get::<CallOrderObject>(call_id.to_object_id())
            .unwrap()
            .collateral,
        1895
    );

    // limit order1 should be filled
    check!(fixture
        .db
        .find::<LimitOrderObject>(order1_id.to_object_id())
        .unwrap()
        .is_none());

    // limit order2 should not change due to MSSR
    check!(fixture
        .db
        .find::<LimitOrderObject>(order2_id.to_object_id())
        .unwrap()
        .is_some());
    check_eq!(
        fixture
            .db
            .get::<LimitOrderObject>(order2_id.to_object_id())
            .unwrap()
            .for_sale,
        100
    );
    check_eq!(
        fixture
            .db
            .get::<LimitOrderObject>(order2_id.to_object_id())
            .unwrap()
            .amount_to_receive()
            .amount
            .get(),
        115
    );

    check_eq!(fixture.get_balance(borrower.id, mpa_id), 0);
    check_eq!(fixture.get_balance(borrower.id, core_id), init_amount - 2000);
    check_eq!(fixture.get_balance(seller.id, mpa_id), 800);
    check_eq!(fixture.get_balance(seller.id, core_id), init_amount + 105);

    // asset owner updates MSSR
    aubop
        .new_options
        .extensions
        .value
        .maximum_short_squeeze_ratio = Some(1200);
    push_op(&mut fixture, Operation::AssetUpdateBitasset(aubop.clone())).unwrap();

    current_feed = bitasset_data(&fixture, mpa_id).current_feed;
    check!(current_feed.settlement_price == f.settlement_price);
    check!(current_feed.core_exchange_rate == f.core_exchange_rate);
    check_eq!(current_feed.maintenance_collateral_ratio, 3000);
    check_eq!(current_feed.maximum_short_squeeze_ratio, 1200);
    check_eq!(current_feed.initial_collateral_ratio, feed_icr);

    // borrower should get margin called
    check!(fixture
        .db
        .find::<CallOrderObject>(call_id.to_object_id())
        .unwrap()
        .is_some());
    check_eq!(fixture.db.get::<CallOrderObject>(call_id.to_object_id()).unwrap().debt, 800);
    check_eq!(
        fixture
            .db
            .get::<CallOrderObject>(call_id.to_object_id())
            .unwrap()
            .collateral,
        1780
    );

    // limit order2 should be filled
    check!(fixture
        .db
        .find::<LimitOrderObject>(order2_id.to_object_id())
        .unwrap()
        .is_none());

    check_eq!(fixture.get_balance(borrower.id, mpa_id), 0);
    check_eq!(fixture.get_balance(borrower.id, core_id), init_amount - 2000);
    check_eq!(fixture.get_balance(seller.id, mpa_id), 800);
    check_eq!(
        fixture.get_balance(seller.id, core_id),
        init_amount + 105 + 115
    );

    fixture.generate_block();
}

/// The body of `invalid_flags_in_asset`, shared with
/// [`invalid_flags_in_asset_after_hf2467`] as `INVOKE` shares it.
///
/// `hf2467` is the C++ fixture member: with it set, the body also advances past
/// the core-2467 maintenance time and `valid_bitflag` keeps
/// `disable_collateral_bidding`.
fn pass_invalid_flags_in_asset(fixture: &mut DatabaseFixture, hf2467: bool) {
    // Proceeds to a recent hard fork
    fixture
        .generate_blocks_until(hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(*fixture, sam, feeder);

    let init_amount = 10_000_000 * BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(feeder.id, core(init_amount)).unwrap();

    let bitmask = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
    let uiamask = DEFAULT_UIA_ASSET_ISSUER_PERMISSION;

    // high bits are set
    let bitflag = !IssuerPermissions::GLOBAL_SETTLE & !IssuerPermissions::COMMITTEE_FED_ASSET;
    // high bits are set
    let uiaflag = !(bitmask ^ uiamask);

    // Able to create UIA with invalid flags
    let mut acop = AssetCreateOperation {
        issuer: sam.id,
        symbol: "SAMCOIN".to_string(),
        precision: 2,
        ..AssetCreateOperation::default()
    };
    acop.common_options.core_exchange_rate =
        Price::new(Asset::new(1, AssetId::new(1).unwrap()), core(1));
    acop.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    acop.common_options.market_fee_percent = 100;
    acop.common_options.flags = uiaflag;
    acop.common_options.issuer_permissions = uiamask;

    let ptx = push_op(fixture, Operation::AssetCreate(acop.clone())).unwrap();
    let samcoin_id = AssetId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(ptx.operation_results[0].clone())
            .unwrap(),
    )
    .unwrap();

    // There are invalid bits in flags
    check!(options(fixture, samcoin_id).flags & !UIA_VALID_FLAGS_MASK != 0);

    // Able to create MPA with invalid flags
    let mut acop2 = acop.clone();
    acop2.symbol = "SAMBIT".to_string();
    acop2.bitasset_opts = Some(BitassetOptions::default());
    acop2.common_options.flags = bitflag;
    acop2.common_options.issuer_permissions = bitmask;

    let ptx = push_op(fixture, Operation::AssetCreate(acop2.clone())).unwrap();
    let sambit_id = AssetId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(ptx.operation_results[0].clone())
            .unwrap(),
    )
    .unwrap();

    // There are invalid bits in flags
    check!(options(fixture, sambit_id).flags & !VALID_FLAGS_MASK_CPP != 0);

    // Unable to correct the invalid flags of the UIA
    let mut auop = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: samcoin_id,
        new_options: options(fixture, samcoin_id),
        ..AssetUpdateOperation::default()
    };
    auop.new_options.flags = 0;

    require_throw!(push_op(fixture, Operation::AssetUpdate(auop.clone())));

    // Unable to correct the invalid flags of the MPA
    let mut auop2 = AssetUpdateOperation {
        issuer: sam.id,
        asset_to_update: sambit_id,
        new_options: options(fixture, sambit_id),
        ..AssetUpdateOperation::default()
    };
    auop2.new_options.flags = 0;

    require_throw!(push_op(fixture, Operation::AssetUpdate(auop2.clone())));

    // advance to bsip48/75 hard fork
    fixture
        .generate_blocks_until(hardfork_bsip_48_75_time(), true, SKIP_ALL)
        .unwrap();
    if hf2467 {
        // Note: tests hf core-2281 too, assumes hf core-2281 and hf core-2467
        // occur at the same time
        let maintenance_interval = fixture
            .db
            .get_global_properties()
            .parameters
            .maintenance_interval;
        fixture
            .generate_blocks_until(
                TimePointSec::new(
                    hardfork_core_2467_time().sec_since_epoch() - maintenance_interval,
                ),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
    }
    fixture.set_expiration();

    // take a look at flags of UIA
    check!(options(fixture, samcoin_id).flags != UIA_VALID_FLAGS_MASK);

    // Try to update UIA but leave some invalid flags, should fail
    auop.new_options = options(fixture, samcoin_id);
    let mut bit: u16 = 0x8000;
    while bit > 0 {
        auop.new_options.flags = UIA_VALID_FLAGS_MASK | bit;
        if auop.new_options.flags == UIA_VALID_FLAGS_MASK {
            bit >>= 1;
            continue;
        }
        require_throw!(push_op(fixture, Operation::AssetUpdate(auop.clone())));
        // Unable to propose either if the bit is not a valid bit for MPA
        if bit & VALID_FLAGS_MASK_CPP == 0 {
            require_throw!(try_propose(
                fixture,
                Operation::AssetUpdate(auop.clone()),
                TEMP_ACCOUNT
            ));
        }
        bit >>= 1;
    }

    // Unset the invalid bits in flags, should succeed
    auop.new_options.flags = UIA_VALID_FLAGS_MASK;
    push_op(fixture, Operation::AssetUpdate(auop.clone())).unwrap();

    check_eq!(options(fixture, samcoin_id).flags, UIA_VALID_FLAGS_MASK);

    // Able to propose too
    propose(fixture, Operation::AssetUpdate(auop.clone()), TEMP_ACCOUNT);

    // take a look at flags of MPA
    let mut valid_bitflag = VALID_FLAGS_MASK_CPP & !IssuerPermissions::COMMITTEE_FED_ASSET;
    if !hf2467 {
        // Note: actually it is for hf core-2281
        valid_bitflag &= !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    }
    check!(options(fixture, sambit_id).flags != valid_bitflag);

    // Try to update MPA but leave some invalid flags, should fail
    auop2.new_options = options(fixture, sambit_id);
    let mut bit: u16 = 0x8000;
    while bit > 0 {
        auop2.new_options.flags = valid_bitflag | bit;
        if auop2.new_options.flags == valid_bitflag {
            bit >>= 1;
            continue;
        }
        require_throw!(push_op(fixture, Operation::AssetUpdate(auop2.clone())));
        // Unable to propose either
        require_throw!(try_propose(
            fixture,
            Operation::AssetUpdate(auop2.clone()),
            TEMP_ACCOUNT
        ));
        bit >>= 1;
    }

    // Unset the invalid bits in flags, should succeed
    auop2.new_options.flags = valid_bitflag;
    push_op(fixture, Operation::AssetUpdate(auop2.clone())).unwrap();

    check_eq!(options(fixture, sambit_id).flags, valid_bitflag);

    // Able to propose too
    propose(fixture, Operation::AssetUpdate(auop2.clone()), TEMP_ACCOUNT);

    // Unable to create a new UIA with an unknown bit in flags
    acop.symbol = "NEWSAMCOIN".to_string();
    // With all possible bits in permissions set to 1
    // Note: the C++ assigns this to `acop2`, but the loop pushes `acop`; the
    // port keeps the C++ behavior.
    acop2.common_options.issuer_permissions = UIA_ASSET_ISSUER_PERMISSION_MASK;
    let mut bit: u16 = 0x8000;
    while bit > 0 {
        acop.common_options.flags = UIA_VALID_FLAGS_MASK | bit;
        if acop.common_options.flags == UIA_VALID_FLAGS_MASK {
            bit >>= 1;
            continue;
        }
        require_throw!(push_op(fixture, Operation::AssetCreate(acop.clone())));
        // Unable to propose either
        require_throw!(try_propose(
            fixture,
            Operation::AssetCreate(acop.clone()),
            TEMP_ACCOUNT
        ));
        bit >>= 1;
    }

    // Able to create a new UIA with a valid flags field
    acop.common_options.flags = UIA_VALID_FLAGS_MASK;
    let ptx = push_op(fixture, Operation::AssetCreate(acop.clone())).unwrap();
    let newsamcoin_id = AssetId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(ptx.operation_results[0].clone())
            .unwrap(),
    )
    .unwrap();

    check_eq!(options(fixture, newsamcoin_id).flags, UIA_VALID_FLAGS_MASK);

    // Able to propose too
    propose(fixture, Operation::AssetCreate(acop.clone()), TEMP_ACCOUNT);

    // Unable to create a new MPA with an unknown bit in flags
    acop2.symbol = "NEWSAMBIT".to_string();
    // With all possible bits in permissions set to 1
    // Note: tests hf core-2281 too, assumes hf core-2281 and core-2267 occur
    // at the same time
    acop2.common_options.issuer_permissions = if hf2467 {
        ASSET_ISSUER_PERMISSION_MASK
    } else {
        ASSET_ISSUER_PERMISSION_MASK
            & !IssuerPermissions::DISABLE_BSRM_UPDATE
            & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING
    };
    let mut bit: u16 = 0x8000;
    while bit > 0 {
        acop2.common_options.flags = valid_bitflag | bit;
        if acop2.common_options.flags == valid_bitflag {
            bit >>= 1;
            continue;
        }
        require_throw!(push_op(fixture, Operation::AssetCreate(acop2.clone())));
        // Unable to propose either
        require_throw!(try_propose(
            fixture,
            Operation::AssetCreate(acop2.clone()),
            TEMP_ACCOUNT
        ));
        bit >>= 1;
    }

    // Able to create a new MPA with a valid flags field
    acop2.common_options.flags = valid_bitflag;
    let ptx = push_op(fixture, Operation::AssetCreate(acop2.clone())).unwrap();
    let newsambit_id = AssetId::from_object_id(
        parity_vectors::database_fixture::object_id_from_result(ptx.operation_results[0].clone())
            .unwrap(),
    )
    .unwrap();

    check_eq!(options(fixture, newsambit_id).flags, valid_bitflag);

    check!(!fixture.asset(newsambit_id).unwrap().can_owner_update_icr());
    check!(!fixture.asset(newsambit_id).unwrap().can_owner_update_mcr());
    check!(!fixture.asset(newsambit_id).unwrap().can_owner_update_mssr());
    // Note: tests hf core-2281 too, assumes hf core-2281 and core-2267 occur
    // at the same time
    if hf2467 {
        check!(!fixture.asset(newsambit_id).unwrap().can_owner_update_bsrm());
        check!(!fixture.asset(newsambit_id).unwrap().can_bid_collateral());
    } else {
        check!(fixture.asset(newsambit_id).unwrap().can_owner_update_bsrm());
        check!(fixture.asset(newsambit_id).unwrap().can_bid_collateral());
    }

    // Able to propose too
    propose(fixture, Operation::AssetCreate(acop2.clone()), TEMP_ACCOUNT);

    fixture.generate_block();
}

/// `bsip48_75_tests/invalid_flags_in_asset`: after BSIP 48/75, invalid flag
/// bits can be unset but not left in place, in transactions and proposals.
#[test]
fn invalid_flags_in_asset() {
    let mut fixture = fixture_for("invalid_flags_in_asset", "bsip48_75_tests");
    pass_invalid_flags_in_asset(&mut fixture, false);
}

/// `bsip48_75_tests/invalid_flags_in_asset_after_hf2467`: the same body with
/// `hf2467 = true`.
#[test]
fn invalid_flags_in_asset_after_hf2467() {
    let mut fixture = fixture_for("invalid_flags_in_asset_after_hf2467", "bsip48_75_tests");
    fixture.options.hf2467 = true;
    pass_invalid_flags_in_asset(&mut fixture, true);
}
