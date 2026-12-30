//! Port of `tests/tests/bsrm_basic_tests.cpp`.

use chain_core::asset::{AssetBitassetDataObject, AssetObject};
use chain_core::market::CallOrderObject;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use protocol::asset::asset::{Asset, Price, PriceFeed};
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::{borrow, cover, publish_feed, try_cover, update_feed_producers};

/// `bsrm_basic_tests/close_debt_position_when_no_feed`: after hardfork 2467 a
/// debt position can be closed even without a price feed.
#[test]
fn close_debt_position_when_no_feed() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("close_debt_position_when_no_feed", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(
                hardfork.sec_since_epoch() - u32::from(maintenance_interval),
            ),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, feeder, borrower);
    fixture
        .fund(borrower.id, Asset::new(10_000_000 * 100_000, AssetId::default()))
        .unwrap();

    let mpa = fixture
        .create_bitasset("TESTBIT", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mpa_object = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(mpa_object.amount(100), Asset::new(1, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    let call = borrow(&mut fixture, borrower.id, mpa_object.amount(100000), Asset::new(2000, AssetId::default())).unwrap();
    let call_id = call.base.id;

    // No valid feed any more.
    update_feed_producers(&mut fixture, mpa, &[sam.id]);
    let bitasset_id = fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());

    // Unable to close the debt position.
    assert!(try_cover(&mut fixture, borrower.id, mpa_object.amount(100000), Asset::new(2000, AssetId::default())).is_err());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());

    // Past the hardfork.
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());

    // Able to close it now.
    cover(&mut fixture, borrower.id, mpa_object.amount(100000), Asset::new(2000, AssetId::default()));
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    fixture.generate_block();
    assert!(bitasset(&fixture).current_feed.settlement_price.is_null());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
}

/// `bsrm_basic_tests/uia_issuer_permissions_update_test`: which issuer
/// permission bits a UIA can set, before and after core-2467.
#[test]
fn uia_issuer_permissions_update_test() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use chain_core::helpers::TimePointSec;
    use parity_vectors::actors;
    use protocol::asset::asset_ops::{AssetReserveOperation, AssetUpdateOperation};
    use protocol::core::operations::Operation;
    use protocol::types::permissions::{
        IssuerPermissions, ASSET_ISSUER_PERMISSION_MASK, UIA_ASSET_ISSUER_PERMISSION_MASK,
    };

    let mut fixture = DatabaseFixture::for_test("uia_issuer_permissions_update_test", "bsrm_basic_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_liquidity_pool_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();

    let old_bitmask = ASSET_ISSUER_PERMISSION_MASK
        & !IssuerPermissions::DISABLE_BSRM_UPDATE
        & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    let new_bitmask1 = ASSET_ISSUER_PERMISSION_MASK;
    let new_bitmask2 = ASSET_ISSUER_PERMISSION_MASK & !IssuerPermissions::DISABLE_BSRM_UPDATE;
    let new_bitmask3 = ASSET_ISSUER_PERMISSION_MASK & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    let uiamask = UIA_ASSET_ISSUER_PERMISSION_MASK;
    let uiaflag = uiamask & !IssuerPermissions::DISABLE_NEW_SUPPLY;

    let samcoin = crate::helpers::create_uia(&mut fixture, "SAMCOIN", sam.id, uiaflag).unwrap();

    let update = |fixture: &mut DatabaseFixture, permissions: u16| {
        let object = fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        options.issuer_permissions = permissions;
        AssetUpdateOperation {
            issuer: sam.id,
            asset_to_update: samcoin,
            new_options: options,
            ..AssetUpdateOperation::default()
        }
    };

    // Able to update with non-UIA issuer permission bits, and to propose.
    let op = update(&mut fixture, old_bitmask & !IssuerPermissions::GLOBAL_SETTLE & !IssuerPermissions::DISABLE_FORCE_SETTLE);
    fixture.push_operation_void(Operation::AssetUpdate(op.clone())).unwrap();
    crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(op), sam.id).unwrap();

    // Issue some.
    fixture.issue_uia(sam.id, Asset::new(1, samcoin)).unwrap();

    // Unable to unset the non-UIA disable bits.
    let perms = fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().options.issuer_permissions;
    for permissions in [
        perms & !IssuerPermissions::DISABLE_ICR_UPDATE,
        perms & !IssuerPermissions::DISABLE_MCR_UPDATE,
        perms & !IssuerPermissions::DISABLE_MSSR_UPDATE,
        uiamask,
    ] {
        let op = update(&mut fixture, permissions);
        assert!(fixture.push_operation(Operation::AssetUpdate(op)).is_err());
    }

    // Advance past core-2467.
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // Proposals still work.
    for permissions in [new_bitmask1, new_bitmask2, new_bitmask3] {
        let op = update(&mut fixture, permissions);
        crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(op), sam.id).unwrap();
    }
    // Direct updates no longer do.
    let rejected = [
        uiamask | IssuerPermissions::WITNESS_FED_ASSET,
        uiamask | IssuerPermissions::COMMITTEE_FED_ASSET,
        uiamask | IssuerPermissions::DISABLE_ICR_UPDATE,
        uiamask | IssuerPermissions::DISABLE_MCR_UPDATE,
        uiamask | IssuerPermissions::DISABLE_MSSR_UPDATE,
        uiamask | IssuerPermissions::DISABLE_BSRM_UPDATE,
        uiamask | IssuerPermissions::DISABLE_COLLATERAL_BIDDING,
    ];
    for permissions in rejected {
        let op = update(&mut fixture, permissions);
        assert!(fixture.push_operation(Operation::AssetUpdate(op)).is_err());
    }

    // Unsetting the non-UIA bits works.
    let op = update(&mut fixture, uiamask);
    fixture.push_operation_void(Operation::AssetUpdate(op)).unwrap();
    assert_eq!(
        fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().options.issuer_permissions,
        uiamask
    );

    // Burn the supply.
    fixture.push_operation_void(Operation::AssetReserve(AssetReserveOperation {
        payer: sam.id,
        amount_to_reserve: Asset::new(1, samcoin),
        ..AssetReserveOperation::default()
    })).unwrap();
    let dynamic_id = fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().dynamic_asset_data_id;
    assert_eq!(fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().current_supply, 0);

    // Still unable to set the non-UIA bits.
    for permissions in rejected {
        let op = update(&mut fixture, permissions);
        assert!(fixture.push_operation(Operation::AssetUpdate(op)).is_err());
    }
    fixture.generate_block();
}

/// `bsrm_basic_tests/bsrm_hardfork_protection_test`: new BSRM permission
/// bits and bitasset extensions can be proposed before core-2467 but not
/// applied, and both are allowed after it.
#[test]
fn bsrm_hardfork_protection_test() {
    use chain_core::asset::AssetObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset_ops::{
        AssetCreateOperation, AssetUpdateBitassetOperation, AssetUpdateOperation, BitassetOptions,
    };
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::{
        IssuerPermissions, ASSET_ISSUER_PERMISSION_MASK, VALID_FLAGS_MASK,
    };

    let mut fixture = DatabaseFixture::for_test("bsrm_hardfork_protection_test", "bsrm_basic_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_liquidity_pool_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();

    let old_bitmask = ASSET_ISSUER_PERMISSION_MASK
        & !IssuerPermissions::DISABLE_BSRM_UPDATE
        & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    let new_bitmask1 = ASSET_ISSUER_PERMISSION_MASK;
    let new_bitmask2 = ASSET_ISSUER_PERMISSION_MASK & !IssuerPermissions::DISABLE_BSRM_UPDATE;
    let new_bitmask3 = ASSET_ISSUER_PERMISSION_MASK & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
    let old_bitflag = VALID_FLAGS_MASK
        & !IssuerPermissions::COMMITTEE_FED_ASSET
        & !IssuerPermissions::DISABLE_COLLATERAL_BIDDING;

    let mut invalid: Vec<Operation> = Vec::new();
    let mut push_err = |fixture: &mut DatabaseFixture, op: Operation| {
        assert!(fixture.push_operation(op.clone()).is_err());
        invalid.push(op);
    };

    // asset_create_operation.
    let mut create = AssetCreateOperation::default();
    create.issuer = sam.id;
    create.symbol = "SAMCOIN".to_string();
    create.precision = 2;
    create.common_options.core_exchange_rate = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.market_fee_percent = 100;
    create.common_options.flags = old_bitflag;
    create.common_options.issuer_permissions = old_bitmask;
    create.bitasset_opts = Some(BitassetOptions { minimum_feeds: 3, ..BitassetOptions::default() });

    for permissions in [new_bitmask1, new_bitmask2, new_bitmask3] {
        let mut op = create.clone();
        op.common_options.issuer_permissions = permissions;
        push_err(&mut fixture, Operation::AssetCreate(op));
    }
    let mut op = create.clone();
    op.bitasset_opts = Some(BitassetOptions {
        minimum_feeds: 3,
        ..BitassetOptions::default()
    });
    op.bitasset_opts
        .as_mut()
        .unwrap()
        .extensions
        .value
        .black_swan_response_method = Some(0);
    push_err(&mut fixture, Operation::AssetCreate(op));

    // The good one works.
    let samcoin = match fixture.push_operation(Operation::AssetCreate(create.clone())).unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    assert_eq!(fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().options.market_fee_percent, 100);
    let bitasset_id = fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().bitasset_data_id.unwrap();
    assert_eq!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().options.minimum_feeds, 3);
    crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create), sam.id).unwrap();

    // asset_update_operation.
    let update = |fixture: &DatabaseFixture, fee_percent: u16, permissions: u16| {
        let object = fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().clone();
        let mut options = object.options.clone();
        options.market_fee_percent = fee_percent;
        options.issuer_permissions = permissions;
        AssetUpdateOperation {
            issuer: sam.id,
            asset_to_update: samcoin,
            new_options: options,
            ..AssetUpdateOperation::default()
        }
    };
    for permissions in [new_bitmask1, new_bitmask2, new_bitmask3] {
        let op = update(&fixture, 200, permissions);
        push_err(&mut fixture, Operation::AssetUpdate(op));
    }
    let good_update = update(&fixture, 200, old_bitmask);
    fixture.push_operation_void(Operation::AssetUpdate(good_update.clone())).unwrap();
    assert_eq!(fixture.db.get::<AssetObject>(samcoin.to_object_id()).unwrap().options.market_fee_percent, 200);
    crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(good_update), sam.id).unwrap();

    // asset_update_bitasset_operation.
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let mut bitasset_options = bitasset.options.clone();
    bitasset_options.minimum_feeds = 1;
    let mut bad_options = bitasset_options.clone();
    bad_options.extensions.value.black_swan_response_method = Some(1);
    push_err(&mut fixture, Operation::AssetUpdateBitasset(AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: samcoin,
        new_options: bad_options,
        ..AssetUpdateBitassetOperation::default()
    }));
    let good_bitasset_update = AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: samcoin,
        new_options: bitasset_options,
        ..AssetUpdateBitassetOperation::default()
    };
    fixture.push_operation_void(Operation::AssetUpdateBitasset(good_bitasset_update.clone())).unwrap();
    assert_eq!(fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().options.minimum_feeds, 1);
    crate::helpers::try_propose(&mut fixture, Operation::AssetUpdateBitasset(good_bitasset_update), sam.id).unwrap();

    // The invalid ones cannot be proposed yet.
    for op in &invalid {
        assert!(crate::helpers::try_propose(&mut fixture, op.clone(), sam.id).is_err());
    }
    fixture.generate_block();

    // Advance past core-2467.
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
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

    // Now they can.
    for op in invalid {
        crate::helpers::try_propose(&mut fixture, op, sam.id).unwrap();
    }
    fixture.generate_block();
}

/// `bsrm_basic_tests/bsrm_asset_permissions_flags_extensions_test`: the
/// `disable_bsrm_update` flag/bit and the BSRM extension for each asset kind.
#[test]
fn bsrm_asset_permissions_flags_extensions_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use parity_vectors::actors;
    use protocol::asset::asset_ops::{
        AssetCreateOperation, AssetOptions, AssetUpdateBitassetOperation, AssetUpdateOperation,
        BitassetOptions,
    };
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::{IssuerPermissions, UIA_ASSET_ISSUER_PERMISSION_MASK};

    let mut fixture = DatabaseFixture::for_test("bsrm_asset_permissions_flags_extensions_test", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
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

    let disable = IssuerPermissions::DISABLE_BSRM_UPDATE;
    // All three kinds reject the flag on creation.
    assert!(fixture.create_prediction_market("TESTPM", sam.id, 0, disable as u16, 5, AssetId::default()).is_err());
    assert!(fixture.create_bitasset("TESTBIT", sam.id, 0, disable, 5, AssetId::default(), fc_base::safe::Safe::new(MAX_SHARE_SUPPLY), None, None).is_err());
    assert!(crate::helpers::create_uia(&mut fixture, "TESTUIA", sam.id, disable).is_err());

    let pm = fixture.create_prediction_market("TESTPM", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE as u16, 5, AssetId::default()).unwrap();
    let mpa = fixture.create_bitasset("TESTBIT", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), fc_base::safe::Safe::new(MAX_SHARE_SUPPLY), None, None).unwrap();
    let uia = crate::helpers::create_uia(&mut fixture, "TESTUIA", sam.id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();

    let update = |fixture: &DatabaseFixture, asset: AssetId, change: &dyn Fn(&mut AssetOptions)| {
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
    // Setting the flag is rejected by push and by proposal for every kind.
    for asset in [pm, mpa, uia] {
        let op = update(&fixture, asset, &|options| options.flags |= disable);
        assert!(fixture.push_operation(Operation::AssetUpdate(op.clone())).is_err());
        assert!(crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(op), sam.id).is_err());
    }
    // The permission bit is rejected by push but accepted by proposal for PM and UIA.
    for asset in [pm, uia] {
        let op = update(&fixture, asset, &|options| options.issuer_permissions |= disable);
        assert!(fixture.push_operation(Operation::AssetUpdate(op.clone())).is_err());
        crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(op), sam.id).unwrap();
    }

    let price = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    let mut create = AssetCreateOperation::default();
    create.issuer = sam.id;
    create.symbol = "SAMCOIN".to_string();
    create.precision = 2;
    create.common_options.core_exchange_rate = price;
    create.common_options.max_supply = fc_base::safe::Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.market_fee_percent = 100;
    create.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    create.common_options.issuer_permissions = UIA_ASSET_ISSUER_PERMISSION_MASK | disable;
    assert!(fixture.push_operation(Operation::AssetCreate(create.clone())).is_err());
    assert!(crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create.clone()), sam.id).is_err());
    // Without it, the UIA is created.
    create.common_options.issuer_permissions = UIA_ASSET_ISSUER_PERMISSION_MASK;
    fixture.push_operation(Operation::AssetCreate(create.clone())).unwrap();

    // A PM with the permission bit (and with BSRM in extensions) is rejected.
    create.symbol = "SAMPM".to_string();
    create.precision = 5;
    create.is_prediction_market = true;
    create.common_options.issuer_permissions =
        UIA_ASSET_ISSUER_PERMISSION_MASK | IssuerPermissions::GLOBAL_SETTLE | disable;
    create.bitasset_opts = Some(BitassetOptions::default());
    assert!(fixture.push_operation(Operation::AssetCreate(create.clone())).is_err());
    assert!(crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create.clone()), sam.id).is_err());

    // With BSRM in extensions.
    create.common_options.issuer_permissions =
        UIA_ASSET_ISSUER_PERMISSION_MASK | IssuerPermissions::GLOBAL_SETTLE;
    create.bitasset_opts.as_mut().unwrap().extensions.value.black_swan_response_method = Some(0);
    assert!(fixture.push_operation(Operation::AssetCreate(create.clone())).is_err());
    assert!(crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create.clone()), sam.id).is_err());

    // With neither.
    create.bitasset_opts.as_mut().unwrap().extensions.value.black_swan_response_method = None;
    fixture.push_operation(Operation::AssetCreate(create)).unwrap();

    // A bitasset update that sets BSRM is rejected by push but accepted by proposal.
    let bitasset_id = fixture.db.get::<AssetObject>(pm.to_object_id()).unwrap().bitasset_data_id.unwrap();
    let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    let mut options = bitasset.options.clone();
    options.extensions.value.black_swan_response_method = Some(1);
    let op = AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: pm,
        new_options: options,
        ..AssetUpdateBitassetOperation::default()
    };
    assert!(fixture.push_operation(Operation::AssetUpdateBitasset(op.clone())).is_err());
    crate::helpers::try_propose(&mut fixture, Operation::AssetUpdateBitasset(op), sam.id).unwrap();

    fixture.generate_block();
}

/// `bsrm_basic_tests/bsrm_asset_owner_permissions_update_bsrm`.
#[test]
fn bsrm_asset_owner_permissions_update_bsrm() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{AssetUpdateBitassetOperation, AssetUpdateOperation};
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("bsrm_asset_owner_permissions_update_bsrm", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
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
    for who in [sam.id, feeder.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();
    }

    let mpa = fixture.create_bitasset("TESTBIT", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY), None, None).unwrap();
    let object = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
    let bitasset_id = object(&fixture).bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert!(object(&fixture).can_owner_update_bsrm());
    assert!(bitasset(&fixture).options.extensions.value.black_swan_response_method.is_none());
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), protocol::asset::asset_ops::BlackSwanResponseType::GlobalSettlement as u8);

    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mpa_object = object(&fixture);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(mpa_object.amount(1), Asset::new(1, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    let update = |fixture: &DatabaseFixture, change: &dyn Fn(&mut protocol::asset::asset_ops::AssetOptions)| {
        let mut options = object(fixture).options.clone();
        change(&mut options);
        AssetUpdateOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: options,
            ..AssetUpdateOperation::default()
        }
    };
    let bitasset_update = |fixture: &DatabaseFixture, bsrm: Option<u8>, delay: bool| {
        let mut options = bitasset(fixture).options.clone();
        options.extensions.value.black_swan_response_method = bsrm;
        if delay {
            options.force_settlement_delay_sec += 1;
        }
        AssetUpdateBitassetOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: options,
            ..AssetUpdateBitassetOperation::default()
        }
    };

    // Disable the owner's permission to update the BSRM.
    fixture.push_operation_void(Operation::AssetUpdate(update(&fixture, &|options| options.issuer_permissions |= IssuerPermissions::DISABLE_BSRM_UPDATE))).unwrap();
    assert!(!object(&fixture).can_owner_update_bsrm());

    // The owner cannot update it.
    assert!(fixture.push_operation(Operation::AssetUpdateBitasset(bitasset_update(&fixture, Some(1), false))).is_err());
    assert!(bitasset(&fixture).options.extensions.value.black_swan_response_method.is_none());

    // Enable the permission again.
    fixture.push_operation_void(Operation::AssetUpdate(update(&fixture, &|options| options.issuer_permissions &= !IssuerPermissions::DISABLE_BSRM_UPDATE))).unwrap();
    assert!(object(&fixture).can_owner_update_bsrm());

    fixture.push_operation_void(Operation::AssetUpdateBitasset(bitasset_update(&fixture, Some(1), false))).unwrap();
    assert_eq!(bitasset(&fixture).options.extensions.value.black_swan_response_method, Some(1));
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), protocol::asset::asset_ops::BlackSwanResponseType::NoSettlement as u8);

    // The valid range is 0..=3.
    assert!(fixture.push_operation(Operation::AssetUpdateBitasset(bitasset_update(&fixture, Some(4), false))).is_err());

    // Some debt.
    let mpa_object = object(&fixture);
    borrow(&mut fixture, sam.id, mpa_object.amount(1000), Asset::new(2000, AssetId::default()));

    // Disable the permission again.
    fixture.push_operation_void(Operation::AssetUpdate(update(&fixture, &|options| options.issuer_permissions |= IssuerPermissions::DISABLE_BSRM_UPDATE))).unwrap();
    assert!(!object(&fixture).can_owner_update_bsrm());
    assert!(fixture.push_operation(Operation::AssetUpdateBitasset(bitasset_update(&fixture, Some(0), false))).is_err());
    assert!(fixture.push_operation(Operation::AssetUpdateBitasset(bitasset_update(&fixture, None, false))).is_err());

    // Other parameters with permission can still be updated.
    fixture.push_operation_void(Operation::AssetUpdateBitasset(bitasset_update(&fixture, Some(1), true))).unwrap();
    assert_eq!(bitasset(&fixture).options.extensions.value.black_swan_response_method, Some(1));

    // The permission cannot be enabled again.
    assert!(fixture.push_operation(Operation::AssetUpdate(update(&fixture, &|options| options.issuer_permissions &= !IssuerPermissions::DISABLE_BSRM_UPDATE))).is_err());
    assert!(!object(&fixture).can_owner_update_bsrm());

    fixture.generate_block();
}

/// `bsrm_basic_tests/update_bsrm_after_gs`: the BSRM response method cannot be
/// updated during a global settlement, and can after the revive.
#[test]
fn update_bsrm_after_gs() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{AssetUpdateBitassetOperation, BlackSwanResponseType};
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("update_bsrm_after_gs", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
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
    actors!(fixture, sam, feeder, borrower);
    fixture.fund(borrower.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();

    let mpa = fixture.create_bitasset("TESTBIT", sam.id, 0, IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY), None, None).unwrap();
    let object = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
    let bitasset_id = object(&fixture).bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), BlackSwanResponseType::GlobalSettlement as u8);
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());

    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mpa_object = object(&fixture);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(mpa_object.amount(100), Asset::new(1, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    let call_id = borrow(&mut fixture, borrower.id, mpa_object.amount(100_000), Asset::new(2000, AssetId::default())).unwrap().base.id;

    // A new feed makes the position undercollateralized: GS.
    feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(22, AssetId::default()));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), BlackSwanResponseType::GlobalSettlement as u8);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());

    // The BSRM cannot be updated during GS.
    let update = |fixture: &DatabaseFixture, method: u8| AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: mpa,
        new_options: {
            let mut options = bitasset(fixture).options.clone();
            options.extensions.value.black_swan_response_method = Some(method);
            options
        },
        ..AssetUpdateBitassetOperation::default()
    };
    for method in 1..=3u8 {
        assert!(fixture.push_operation(Operation::AssetUpdateBitasset(update(&fixture, method))).is_err());
    }
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), BlackSwanResponseType::GlobalSettlement as u8);
    assert!(bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    // Revive it.
    feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(3, AssetId::default()));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    // Now the BSRM can be updated.
    for method in 1..=3u8 {
        fixture.push_operation_void(Operation::AssetUpdateBitasset(update(&fixture, method))).unwrap();
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), method);
        if method != 3 {
            fixture.push_operation_void(Operation::AssetUpdateBitasset(update(&fixture, 0))).unwrap();
            assert_eq!(bitasset(&fixture).get_black_swan_response_method(), BlackSwanResponseType::GlobalSettlement as u8);
        }
    }
    fixture.generate_block();
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 3);
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
}

/// `bsrm_basic_tests/update_bsrm_after_individual_settlement_to_fund`.
#[test]
fn update_bsrm_after_individual_settlement_to_fund() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{
        AssetCreateOperation, AssetUpdateBitassetOperation, BitassetOptions, BlackSwanResponseType,
    };
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;

    use crate::helpers::{borrow, force_settle, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("update_bsrm_after_individual_settlement_to_fund", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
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
    actors!(fixture, sam, feeder, borrower, borrower2);
    for who in [borrower.id, borrower2.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();
    }

    let bsrm_value = BlackSwanResponseType::IndividualSettlementToFund as u8;

    let mut create = AssetCreateOperation::default();
    create.issuer = sam.id;
    create.symbol = "SAMMPA".to_string();
    create.precision = 2;
    create.common_options.core_exchange_rate = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.market_fee_percent = 100;
    create.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    create.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
    create.bitasset_opts = Some(BitassetOptions { minimum_feeds: 1, ..BitassetOptions::default() });
    create.bitasset_opts.as_mut().unwrap().extensions.value.black_swan_response_method = Some(bsrm_value);

    let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let object = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
    let bitasset_id = object(&fixture).bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mpa_object = object(&fixture);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(mpa_object.amount(100), Asset::new(1, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    let call_id = borrow(&mut fixture, borrower.id, mpa_object.amount(100_000), Asset::new(2000, AssetId::default())).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, mpa_object.amount(100_000), Asset::new(8000, AssetId::default())).unwrap().base.id;

    // A new feed makes the first position undercollateralized.
    feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(22, AssetId::default()));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    assert!(bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());

    // The BSRM cannot be changed during the settlement.
    let update = |fixture: &DatabaseFixture, method: u8| AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: mpa,
        new_options: {
            let mut options = bitasset(fixture).options.clone();
            options.extensions.value.black_swan_response_method = Some(method);
            options
        },
        ..AssetUpdateBitassetOperation::default()
    };
    for method in 0..=3u8 {
        if method == bsrm_value {
            continue;
        }
        assert!(fixture.push_operation(Operation::AssetUpdateBitasset(update(&fixture, method))).is_err());
    }
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
    assert!(bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    // Settle the debt.
    force_settle(&mut fixture, borrower2.id, mpa_object.amount(100_000)).unwrap();
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    // Now the BSRM can be set.
    for method in 0..=3u8 {
        if method == bsrm_value {
            continue;
        }
        fixture.push_operation_void(Operation::AssetUpdateBitasset(update(&fixture, method))).unwrap();
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), method);
        if method != 3 {
            fixture.push_operation_void(Operation::AssetUpdateBitasset(update(&fixture, bsrm_value))).unwrap();
            assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
        }
    }
    fixture.generate_block();
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 3);
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
}

/// `bsrm_basic_tests/update_bsrm_after_individual_settlement_to_order`.
#[test]
fn update_bsrm_after_individual_settlement_to_order() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{
        AssetCreateOperation, AssetUpdateBitassetOperation, BitassetOptions, BlackSwanResponseType,
    };
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;

    use crate::helpers::{borrow, create_sell_order, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("update_bsrm_after_individual_settlement_to_order", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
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
    actors!(fixture, sam, feeder, borrower, borrower2);
    for who in [borrower.id, borrower2.id] {
        fixture.fund(who, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();
    }

    let bsrm_value = BlackSwanResponseType::IndividualSettlementToOrder as u8;

    let mut create = AssetCreateOperation::default();
    create.issuer = sam.id;
    create.symbol = "SAMMPA".to_string();
    create.precision = 2;
    create.common_options.core_exchange_rate = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.market_fee_percent = 100;
    create.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
    create.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
    create.bitasset_opts = Some(BitassetOptions { minimum_feeds: 1, ..BitassetOptions::default() });
    create.bitasset_opts.as_mut().unwrap().extensions.value.black_swan_response_method = Some(bsrm_value);

    let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    let object = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
    let bitasset_id = object(&fixture).bitasset_data_id.unwrap();
    let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    update_feed_producers(&mut fixture, mpa, &[feeder.id]);
    let mpa_object = object(&fixture);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(mpa_object.amount(100), Asset::new(1, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    feed.maintenance_collateral_ratio = 1850;
    feed.maximum_short_squeeze_ratio = 1250;
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    let call_id = borrow(&mut fixture, borrower.id, mpa_object.amount(100_000), Asset::new(2000, AssetId::default())).unwrap().base.id;
    let call2_id = borrow(&mut fixture, borrower2.id, mpa_object.amount(100_000), Asset::new(8000, AssetId::default())).unwrap().base.id;

    // A new feed makes the first position undercollateralized: settlement to order.
    feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(22, AssetId::default()));
    publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_some());
    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());

    // The BSRM cannot be changed during the settlement.
    let update = |fixture: &DatabaseFixture, method: u8| AssetUpdateBitassetOperation {
        issuer: sam.id,
        asset_to_update: mpa,
        new_options: {
            let mut options = bitasset(fixture).options.clone();
            options.extensions.value.black_swan_response_method = Some(method);
            options
        },
        ..AssetUpdateBitassetOperation::default()
    };
    for method in 0..=3u8 {
        if method == bsrm_value {
            continue;
        }
        assert!(fixture.push_operation(Operation::AssetUpdateBitasset(update(&fixture, method))).is_err());
    }
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_some());

    // Fill the individual settlement order.
    assert!(create_sell_order(&mut fixture, borrower2.id, mpa_object.amount(100_000), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default())).is_none());
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

    // Now the BSRM can be set.
    for method in 0..=3u8 {
        if method == bsrm_value {
            continue;
        }
        fixture.push_operation_void(Operation::AssetUpdateBitasset(update(&fixture, method))).unwrap();
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), method);
        if method != 2 {
            fixture.push_operation_void(Operation::AssetUpdateBitasset(update(&fixture, bsrm_value))).unwrap();
            assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
        }
    }
    fixture.generate_block();
    assert_eq!(bitasset(&fixture).get_black_swan_response_method(), 2);
    assert!(!bitasset(&fixture).is_globally_settled());
    assert!(!bitasset(&fixture).is_individually_settled_to_fund());
    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
}

/// `bsrm_basic_tests/undercollateralized_and_update_bsrm_from_no_settlement`:
/// updating the BSRM away from `no_settlement` while the least collateralized
/// short is undercollateralized, for each other response type, undoing each
/// pass with `pop_block`.
#[test]
fn undercollateralized_and_update_bsrm_from_no_settlement() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{
        AssetCreateOperation, AssetUpdateBitassetOperation, BitassetOptions, BlackSwanResponseType,
    };
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("undercollateralized_and_update_bsrm_from_no_settlement", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();

    let bsrm_value = BlackSwanResponseType::NoSettlement as u8;
    for method in 0..=3u8 {
        if method == bsrm_value {
            continue;
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2);
        for who in [borrower.id, borrower2.id] {
            fixture.fund(who, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();
        }

        let mut create = AssetCreateOperation::default();
        create.issuer = sam.id;
        create.symbol = "SAMMPA".to_string();
        create.precision = 2;
        create.common_options.core_exchange_rate = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
        create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
        create.common_options.market_fee_percent = 100;
        create.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
        create.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
        create.bitasset_opts = Some(BitassetOptions { minimum_feeds: 1, ..BitassetOptions::default() });
        create.bitasset_opts.as_mut().unwrap().extensions.value.black_swan_response_method = Some(bsrm_value);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let object = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let bitasset_id = object(&fixture).bitasset_data_id.unwrap();
        let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm_value);
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mpa_object = object(&fixture);
        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(mpa_object.amount(100), Asset::new(1, AssetId::default()));
        feed.core_exchange_rate = feed.settlement_price;
        feed.maintenance_collateral_ratio = 1850;
        feed.maximum_short_squeeze_ratio = 1250;
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

        let call_id = borrow(&mut fixture, borrower.id, mpa_object.amount(100_000), Asset::new(2000, AssetId::default())).unwrap().base.id;
        let call2_id = borrow(&mut fixture, borrower2.id, mpa_object.amount(100_000), Asset::new(8000, AssetId::default())).unwrap().base.id;

        // The least collateralized short is undercollateralized, but with
        // no_settlement nothing is settled.
        feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(22, AssetId::default()));
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
        assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());
        assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());

        // Updating the BSRM applies the new response immediately.
        let update = AssetUpdateBitassetOperation {
            issuer: sam.id,
            asset_to_update: mpa,
            new_options: {
                let mut options = bitasset(&fixture).options.clone();
                options.extensions.value.black_swan_response_method = Some(method);
                options
            },
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.push_operation_void(Operation::AssetUpdateBitasset(update)).unwrap();

        let check_result = |fixture: &DatabaseFixture| {
            let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap();
            assert_eq!(bitasset.get_black_swan_response_method(), method);
            match method {
                m if m == BlackSwanResponseType::GlobalSettlement as u8 => {
                    assert!(bitasset.is_globally_settled());
                    assert!(!bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
                }
                m if m == BlackSwanResponseType::IndividualSettlementToFund as u8 => {
                    assert!(!bitasset.is_globally_settled());
                    assert!(bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
                }
                m if m == BlackSwanResponseType::IndividualSettlementToOrder as u8 => {
                    assert!(!bitasset.is_globally_settled());
                    assert!(!bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_some());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
                }
                _ => panic!("This should not happen"),
            }
        };
        check_result(&fixture);
        fixture.generate_block();
        check_result(&fixture);
        fixture.pop_block().unwrap();
    }
}

/// `bsrm_basic_tests/manual_gs_test`: manually triggering global settlement
/// through `asset_global_settle` for each BSRM type, before and after the
/// core-2591 hardfork, with the settlement-fund accounting checked each time.
#[test]
fn manual_gs_test() {
    use chain_core::asset::{AssetBitassetDataObject, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::{AssetCreateOperation, BitassetOptions, BlackSwanResponseType};
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::object_id::ObjectIdType;
    use protocol::types::permissions::ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;

    use crate::helpers::{
        borrow, publish_feed, try_force_global_settle, update_feed_producers,
    };

    let mut fixture = DatabaseFixture::for_test("manual_gs_test", "bsrm_basic_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2467_time();
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();

    for i in 0..8u8 {
        let bsrm = i % 4;
        if i == 4 {
            // Advance to core-2591 hardfork.
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_2591_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, sam, feeder, borrower, borrower2);
        for who in [borrower.id, borrower2.id] {
            fixture.fund(who, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();
        }

        let mut create = AssetCreateOperation::default();
        create.issuer = sam.id;
        create.symbol = "SAMMPA".to_string();
        create.precision = 2;
        create.common_options.core_exchange_rate = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
        create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
        create.common_options.market_fee_percent = 100;
        create.common_options.flags = protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE;
        create.common_options.issuer_permissions = ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK;
        create.bitasset_opts = Some(BitassetOptions { minimum_feeds: 1, ..BitassetOptions::default() });
        create.bitasset_opts.as_mut().unwrap().extensions.value.black_swan_response_method = Some(bsrm);
        create.bitasset_opts.as_mut().unwrap().extensions.value.margin_call_fee_ratio = Some(11);
        let mpa = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
            protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        };
        let object = |fixture: &DatabaseFixture| fixture.db.get::<AssetObject>(mpa.to_object_id()).unwrap().clone();
        let bitasset_id = object(&fixture).bitasset_data_id.unwrap();
        let bitasset = |fixture: &DatabaseFixture| fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
        assert_eq!(bitasset(&fixture).get_black_swan_response_method(), bsrm);
        assert!(!bitasset(&fixture).is_individually_settled_to_fund());
        assert!(!bitasset(&fixture).is_globally_settled());
        assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());

        update_feed_producers(&mut fixture, mpa, &[feeder.id]);
        let mpa_object = object(&fixture);
        let mut feed = PriceFeed::default();
        feed.settlement_price = Price::new(mpa_object.amount(100), Asset::new(1, AssetId::default()));
        feed.core_exchange_rate = feed.settlement_price;
        feed.maintenance_collateral_ratio = 1850;
        feed.maximum_short_squeeze_ratio = 1250;
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

        let call_id = borrow(&mut fixture, borrower.id, mpa_object.amount(100_000), Asset::new(2000, AssetId::default())).unwrap().base.id;
        let call2_id = borrow(&mut fixture, borrower2.id, mpa_object.amount(100_000), Asset::new(8000, AssetId::default())).unwrap().base.id;

        // The least collateralized short becomes undercollateralized.
        feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(22, AssetId::default()));
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

        let check_result = |fixture: &mut DatabaseFixture, feed: &PriceFeed, bsrm: u8| {
            let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
            assert_eq!(bitasset.median_feed.settlement_price, feed.settlement_price);
            match bsrm {
                0 => {
                    assert_eq!(bitasset.get_black_swan_response_method(), BlackSwanResponseType::GlobalSettlement as u8);
                    assert!(bitasset.is_globally_settled());
                    assert!(!bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
                    assert_eq!(bitasset.individual_settlement_debt, 0);
                    assert_eq!(bitasset.individual_settlement_fund, 0);
                    assert!(!bitasset.is_current_feed_price_capped());
                    assert_eq!(bitasset.current_feed.settlement_price, feed.settlement_price);
                    // Cannot globally settle again.
                    assert!(try_force_global_settle(fixture, mpa, feed.settlement_price).is_err());
                }
                1 => {
                    assert_eq!(bitasset.get_black_swan_response_method(), BlackSwanResponseType::NoSettlement as u8);
                    assert!(!bitasset.is_globally_settled());
                    assert!(!bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_some());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
                    assert_eq!(bitasset.individual_settlement_debt, 0);
                    assert_eq!(bitasset.individual_settlement_fund, 0);
                    assert!(bitasset.is_current_feed_price_capped());
                    assert_eq!(
                        bitasset.current_feed.settlement_price,
                        Price::new(mpa_object.amount(1250), Asset::new(20, AssetId::default()))
                    );
                    // Cannot globally settle at the real price: the least
                    // collateralized short's CR is too low.
                    assert!(try_force_global_settle(fixture, mpa, feed.settlement_price).is_err());
                }
                2 => {
                    assert_eq!(bitasset.get_black_swan_response_method(), BlackSwanResponseType::IndividualSettlementToFund as u8);
                    assert!(!bitasset.is_globally_settled());
                    assert!(bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
                    assert_eq!(bitasset.individual_settlement_debt, 100_000);
                    // MSSR = 1250, MCFR = 11: fee = round_down(2000 * 11 / 1250)
                    // = 17, fund = 2000 - 17 = 1983.
                    assert_eq!(bitasset.individual_settlement_fund, 1983);
                    assert!(bitasset.is_current_feed_price_capped());
                    // current feed = 100000:1983 * (1250-11):1000
                    assert_eq!(
                        bitasset.current_feed.settlement_price,
                        Price::new(mpa_object.amount(123_900), Asset::new(1983, AssetId::default()))
                    );
                }
                3 => {
                    assert_eq!(bitasset.get_black_swan_response_method(), BlackSwanResponseType::IndividualSettlementToOrder as u8);
                    assert!(!bitasset.is_globally_settled());
                    assert!(!bitasset.is_individually_settled_to_fund());
                    assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_some());
                    assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
                    assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_some());
                    assert_eq!(bitasset.individual_settlement_debt, 100_000);
                    assert_eq!(bitasset.individual_settlement_fund, 1983);
                    assert!(!bitasset.is_current_feed_price_capped());
                    assert_eq!(bitasset.current_feed.settlement_price, feed.settlement_price);
                    let order = fixture.db.find_settled_debt_order(mpa).unwrap().unwrap();
                    assert_eq!(order.for_sale, 1983);
                    assert_eq!(order.amount_to_receive().amount.value(), 100_000);
                }
                _ => panic!("This should not happen"),
            }
        };
        check_result(&mut fixture, &feed, bsrm);
        fixture.generate_block();
        check_result(&mut fixture, &feed, bsrm);

        // The collateral price rises.
        feed.settlement_price = Price::new(mpa_object.amount(1000), Asset::new(15, AssetId::default()));
        publish_feed(&mut fixture, mpa, feeder.id, &feed, Some(1900));

        // Globally settle manually.
        match bsrm {
            1 => crate::helpers::force_global_settle(&mut fixture, mpa, Price::new(mpa_object.amount(1000), Asset::new(18, AssetId::default()))),
            2 | 3 => crate::helpers::force_global_settle(&mut fixture, mpa, Price::new(mpa_object.amount(1000), Asset::new(22, AssetId::default()))),
            _ => {}
        }

        let check_result2 = |fixture: &mut DatabaseFixture, feed: &PriceFeed, bsrm: u8| {
            let bitasset = fixture.db.get::<AssetBitassetDataObject>(bitasset_id.to_object_id()).unwrap().clone();
            assert_eq!(bitasset.get_black_swan_response_method(), BlackSwanResponseType::GlobalSettlement as u8);
            assert!(bitasset.is_globally_settled());
            assert!(!bitasset.is_individually_settled_to_fund());
            assert!(fixture.db.find_settled_debt_order(mpa).unwrap().is_none());
            assert!(fixture.db.find::<CallOrderObject>(call_id).unwrap().is_none());
            assert!(fixture.db.find::<CallOrderObject>(call2_id).unwrap().is_none());
            assert!(!bitasset.is_current_feed_price_capped());
            assert_eq!(bitasset.current_feed.settlement_price, feed.settlement_price);
            assert_eq!(bitasset.median_feed.settlement_price, feed.settlement_price);
            match bsrm {
                0 => {}
                1 => {
                    assert_eq!(bitasset.settlement_fund, 3600); // 1800 * 2
                    assert_eq!(bitasset.individual_settlement_debt, 0);
                    assert_eq!(bitasset.individual_settlement_fund, 0);
                }
                2 | 3 => {
                    assert_eq!(bitasset.settlement_fund, 4183); // 1983 + 2200
                    assert_eq!(bitasset.individual_settlement_debt, 0);
                    assert_eq!(bitasset.individual_settlement_fund, 0);
                }
                _ => panic!("This should not happen"),
            }
        };
        check_result2(&mut fixture, &feed, bsrm);
        fixture.generate_block();
        check_result2(&mut fixture, &feed, bsrm);

        // Reset both blocks.
        fixture.pop_block().unwrap();
        fixture.pop_block().unwrap();
    }
}
