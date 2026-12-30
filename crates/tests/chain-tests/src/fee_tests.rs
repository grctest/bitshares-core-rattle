//! Port of `tests/tests/fee_tests.cpp`.

use parity_vectors::database_fixture::DatabaseFixture;
use protocol::asset::asset::{Asset, Price};
use protocol::types::ids::{AccountId, AssetId};

/// `fee_tests/nonzero_fee_test`: once the default fee schedule is enabled, a
/// transfer that pays no fee is rejected with `insufficient_fee`.
#[test]
fn nonzero_fee_test() {
    use parity_vectors::actors;
    use protocol::core::operations::Operation;
    use protocol::ops::transfer::TransferOperation;

    let mut fixture = DatabaseFixture::for_test("nonzero_fee_test", "fee_tests");
    actors!(fixture, alice, bob);
    let core = AssetId::default();
    // `asset::scaled_precision(core precision)`.
    let precision = fixture.db.get_core_asset().precision;
    let prec = 10i64.pow(u32::from(precision));
    let core_amount = |x: i64| Asset::new(x * prec, core);

    fixture
        .transfer(AccountId::default(), alice.id, core_amount(1_000_000))
        .unwrap();
    fixture.enable_fees().unwrap();

    let xfer = TransferOperation {
        from: alice.id,
        to: bob.id,
        amount: core_amount(1000),
        fee: core_amount(0),
        ..TransferOperation::default()
    };
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::Transfer(xfer)];
    fixture.set_expiration();
    fixture.sign(&alice.private_key);
    let error = fixture.push_transaction_with(0).unwrap_err();
    assert_eq!(
        error.code(),
        chain_types::exceptions::INSUFFICIENT_FEE,
        "{error}"
    );
}

/// `fee_tests/asset_claim_fees_test`: the issuer claims the market fees its
/// asset accumulated, only with its own signature and never more than the
/// accumulated amount.
#[test]
fn asset_claim_fees_test() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::AssetClaimFeesOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, create_sell_order, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("asset_claim_fees_test", "fee_tests");
    actors!(fixture, alice, bob, izzy, jill);
    let izzy_key = izzy.private_key.clone();
    let jill_key = jill.private_key.clone();

    let precision = |fixture: &DatabaseFixture, asset: AssetId| -> i64 {
        let precision = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().precision;
        10i64.pow(u32::from(precision))
    };
    let core_prec = precision(&fixture, AssetId::default());
    let core = |x: i64| Asset::new(x * core_prec, AssetId::default());
    for who in [alice.id, bob.id, izzy.id, jill.id] {
        fixture
            .transfer(AccountId::default(), who, core(1_000_000))
            .unwrap();
    }

    let create = |fixture: &mut DatabaseFixture, name: &str, issuer: AccountId, fee: u16| {
        fixture.create_bitasset(
            name,
            issuer,
            fee,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
    };
    let izzycoin = create(&mut fixture, "IZZYCOIN", izzy.id, 100).unwrap();
    let jillcoin = create(&mut fixture, "JILLCOIN", jill.id, 200).unwrap();
    let izzy_prec = precision(&fixture, izzycoin);
    let jill_prec = precision(&fixture, jillcoin);
    let izzy_amount = |x: i64| Asset::new(x * izzy_prec, izzycoin);
    let jill_amount = |x: i64| Asset::new(x * jill_prec, jillcoin);

    update_feed_producers(&mut fixture, izzycoin, &[izzy.id]);
    update_feed_producers(&mut fixture, jillcoin, &[jill.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(izzy_amount(1), core(100));
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1500;
    publish_feed(&mut fixture, izzycoin, izzy.id, &feed, None);
    feed.settlement_price = Price::new(jill_amount(1), core(30));
    publish_feed(&mut fixture, jillcoin, jill.id, &feed, None);
    fixture.enable_fees().unwrap();

    borrow(&mut fixture, alice.id, izzy_amount(200), core(60_000));
    borrow(&mut fixture, bob.id, jill_amount(2000), core(180_000));
    // Alice sells 100 Izzy for 300 Jill; Bob buys up to 200 Izzy for 700 Jill.
    create_sell_order(&mut fixture, alice.id, izzy_amount(100), jill_amount(300), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob.id, jill_amount(700), izzy_amount(200), maximum_time(), Price::unit_price(AssetId::default()));

    let accumulated = |fixture: &DatabaseFixture, asset: AssetId| -> i64 {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        fixture
            .db
            .get::<AssetDynamicDataObject>(object.dynamic_asset_data_id.to_object_id())
            .unwrap()
            .accumulated_fees
    };
    assert_eq!(accumulated(&fixture, izzycoin), izzy_amount(1).amount.get());
    assert_eq!(accumulated(&fixture, jillcoin), jill_amount(6).amount.get());

    let push_claim = |fixture: &mut DatabaseFixture,
                      issuer: AccountId,
                      amount: Asset,
                      signer: &platform_crypto::ecc::PrivateKey|
     -> Result<(), chain_core::database::ChainError> {
        let op = AssetClaimFeesOperation {
            issuer,
            amount_to_claim: amount,
            ..AssetClaimFeesOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::AssetClaimFees(op)];
        fixture.set_fees();
        fixture.set_expiration();
        fixture.sign(signer);
        fixture.push_transaction_with(0).map(|_| ())
    };
    let izzy_satoshi = Asset::new(1, izzycoin);
    let jill_satoshi = Asset::new(1, jillcoin);
    let izzy_plus_one = Asset::new(izzy_amount(1).amount.get() + 1, izzycoin);
    let jill_plus_one = Asset::new(jill_amount(6).amount.get() + 1, jillcoin);
    let jill_two_plus_one = Asset::new(jill_amount(2).amount.get() + 1, jillcoin);

    // More than accumulated, and the wrong asset.
    assert!(push_claim(&mut fixture, izzy.id, izzy_plus_one, &izzy_key).is_err());
    assert!(push_claim(&mut fixture, jill.id, jill_plus_one, &jill_key).is_err());
    assert!(push_claim(&mut fixture, jill.id, izzy_satoshi, &jill_key).is_err());
    assert!(push_claim(&mut fixture, izzy.id, jill_satoshi, &izzy_key).is_err());

    // The wrong signer is rejected; the issuer's own key works.
    assert!(push_claim(&mut fixture, izzy.id, izzy_amount(1), &jill_key).is_err());
    push_claim(&mut fixture, izzy.id, izzy_amount(1), &izzy_key).unwrap();
    assert!(push_claim(&mut fixture, izzy.id, izzy_satoshi, &izzy_key).is_err());
    assert_eq!(accumulated(&fixture, izzycoin), 0);

    assert!(push_claim(&mut fixture, jill.id, jill_amount(4), &izzy_key).is_err());
    push_claim(&mut fixture, jill.id, jill_amount(4), &jill_key).unwrap();
    assert_eq!(accumulated(&fixture, jillcoin), jill_amount(2).amount.get());
    assert!(push_claim(&mut fixture, jill.id, jill_two_plus_one, &jill_key).is_err());
    push_claim(&mut fixture, jill.id, jill_amount(2), &jill_key).unwrap();
    assert_eq!(accumulated(&fixture, jillcoin), 0);
}

/// `fee_tests/asset_claim_pool_test`: the issuer claims the core asset from an
/// asset's fee pool, with the fee payable in any authorized asset.
#[test]
fn asset_claim_pool_test() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::asset::asset_ops::{AssetClaimPoolOperation, AssetFundFeePoolOperation};
    use protocol::core::operations::{Operation, OpWrapper};
    use protocol::core::proposal::{ProposalCreateFeeParams, ProposalCreateOperation};
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("asset_claim_pool_test", "fee_tests");
    actors!(fixture, alice, bob);
    let alice_key = alice.private_key.clone();
    let precision = fixture.db.get_core_asset().precision;
    let prec = 10i64.pow(u32::from(precision));
    let core = |x: i64| Asset::new(x * prec, AssetId::default());
    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let mut create = |fixture: &mut DatabaseFixture, name: &str, issuer: AccountId| {
        fixture
            .create_user_issued_asset_with(
                name,
                issuer,
                0,
                cer,
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap()
    };
    let alicecoin = create(&mut fixture, "ALICECOIN", alice.id);
    let aliceusd = create(&mut fixture, "ALICEUSD", alice.id);
    let bobcoin = create(&mut fixture, "BOBCOIN", bob.id);
    fixture.issue_uia(alice.id, Asset::new(20_000_000, aliceusd)).unwrap();
    fixture.issue_uia(alice.id, Asset::new(10_000_000, alicecoin)).unwrap();
    fixture.transfer(AccountId::default(), alice.id, core(1000)).unwrap();
    fixture.transfer(AccountId::default(), bob.id, core(1000)).unwrap();
    fixture.enable_fees().unwrap();

    let fund_fee_pool = |fixture: &mut DatabaseFixture, from: AccountId, asset: AssetId, amount: i64| {
        let op = AssetFundFeePoolOperation {
            from_account: from,
            asset_id: asset,
            amount: fc_base::safe::Safe::new(amount),
            ..AssetFundFeePoolOperation::default()
        };
        fixture.push_operation_void(Operation::AssetFundFeePool(op)).unwrap();
    };
    let claim_pool = |fixture: &mut DatabaseFixture,
                      issuer: AccountId,
                      asset_to_claim: AssetId,
                      amount: Asset,
                      fee_asset: AssetId|
     -> Result<(), chain_core::database::ChainError> {
        let op = AssetClaimPoolOperation {
            issuer,
            asset_id: asset_to_claim,
            amount_to_claim: amount,
            ..AssetClaimPoolOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::AssetClaimPool(op)];
        // `set_fee(op, fee_asset.options.core_exchange_rate)`.
        let cer = fixture
            .db
            .get::<AssetObject>(fee_asset.to_object_id())
            .unwrap()
            .options
            .core_exchange_rate;
        let schedule = fixture.db.current_fee_schedule().clone();
        for op in &mut fixture.trx.operations {
            schedule.set_fee_operation(op, &cer).unwrap();
        }
        fixture.set_expiration();
        fixture.sign(&alice_key);
        fixture.push_transaction_with(0).map(|_| ())
    };
    let fee_pool = |fixture: &DatabaseFixture, asset: AssetId| -> i64 {
        let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
        fixture
            .db
            .get::<AssetDynamicDataObject>(object.dynamic_asset_data_id.to_object_id())
            .unwrap()
            .fee_pool
    };
    let balance = |fixture: &DatabaseFixture, who: AccountId| -> i64 {
        fixture.db.get_balance(who, AssetId::default()).unwrap().amount.get()
    };

    fund_fee_pool(&mut fixture, alice.id, aliceusd, core(100).amount.get());
    // Nothing in ALICECOIN's pool yet.
    assert!(claim_pool(&mut fixture, alice.id, alicecoin, core(1), AssetId::default()).is_err());
    fund_fee_pool(&mut fixture, alice.id, alicecoin, core(300).amount.get());
    assert_eq!(fee_pool(&fixture, alicecoin), core(300).amount.get());
    assert_eq!(fee_pool(&fixture, aliceusd), core(100).amount.get());
    // Not the issuer, more than the pool, and the fee in the claimed asset.
    assert!(claim_pool(&mut fixture, alice.id, bobcoin, core(200), AssetId::default()).is_err());
    assert!(claim_pool(&mut fixture, alice.id, alicecoin, core(400), AssetId::default()).is_err());
    assert!(claim_pool(&mut fixture, alice.id, alicecoin, core(200), alicecoin).is_err());

    claim_pool(&mut fixture, alice.id, alicecoin, core(200), AssetId::default()).unwrap();
    assert_eq!(fee_pool(&fixture, alicecoin), core(100).amount.get());
    let before = balance(&fixture, alice.id);
    claim_pool(&mut fixture, alice.id, alicecoin, core(100), aliceusd).unwrap();
    assert_eq!(fee_pool(&fixture, alicecoin), 0);
    let after = balance(&fixture, alice.id);
    assert_eq!(before + core(100).amount.get(), after);

    // A proposal carrying the same operation is accepted.
    let claim = AssetClaimPoolOperation {
        issuer: alice.id,
        asset_id: aliceusd,
        amount_to_claim: core(1),
        ..AssetClaimPoolOperation::default()
    };
    let params = fixture
        .db
        .current_fee_schedule()
        .get::<ProposalCreateFeeParams>()
        .unwrap()
        .clone();
    let mut proposal = ProposalCreateOperation {
        fee_paying_account: alice.id,
        proposed_ops: vec![OpWrapper {
            op: Operation::AssetClaimPool(claim),
        }],
        expiration_time: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 86_400,
        ),
        ..ProposalCreateOperation::default()
    };
    proposal.fee = Asset::new(
        (params.fee + u64::from(params.price_per_kbyte)) as i64,
        AssetId::default(),
    );
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
    fixture.set_expiration();
    fixture.sign(&alice_key);
    fixture.push_transaction_with(0).unwrap();
}

/// `fee_tests/defaults_test`: the fee schedule's default parameters, and the
/// bid-collateral fallback to the call-order fee.
#[test]
fn defaults_test() {
    use protocol::asset::fee_schedule::{FeeParameters, FeeSchedule};
    use protocol::asset::market::{
        BidCollateralFeeParams, BidCollateralOperation, CallOrderUpdateFeeParams,
        CallOrderUpdateOperation, ExecuteBidOperation, FillOrderOperation,
        LimitOrderCreateFeeParams, LimitOrderCreateOperation,
    };

    let mut schedule = FeeSchedule::default();

    let default_order_fee = LimitOrderCreateFeeParams::default();
    let fee = schedule.calculate_fee(&LimitOrderCreateOperation::default()).unwrap();
    assert_eq!(default_order_fee.fee as i64, fee.amount.get());
    let fee = schedule.calculate_fee(&FillOrderOperation::default()).unwrap();
    assert_eq!(0, fee.amount.get());
    let fee = schedule.calculate_fee(&ExecuteBidOperation::default()).unwrap();
    assert_eq!(0, fee.amount.get());

    let new_order_fee = LimitOrderCreateFeeParams { fee: 123 };
    schedule
        .parameters
        .insert(FeeParameters::LimitOrderCreate(new_order_fee.clone()));
    let fee = schedule.calculate_fee(&LimitOrderCreateOperation::default()).unwrap();
    assert_eq!(new_order_fee.fee as i64, fee.amount.get());

    // bid_collateral borrows the call_order_update fee when it has none.
    let default_short_fee = CallOrderUpdateFeeParams::default();
    let new_short_fee = CallOrderUpdateFeeParams { fee: 123 };
    let fee = schedule.calculate_fee(&BidCollateralOperation::default()).unwrap();
    assert_eq!(default_short_fee.fee as i64, fee.amount.get());
    schedule
        .parameters
        .insert(FeeParameters::CallOrderUpdate(new_short_fee.clone()));
    let fee = schedule.calculate_fee(&BidCollateralOperation::default()).unwrap();
    assert_eq!(new_short_fee.fee as i64, fee.amount.get());

    let new_bid_fee = BidCollateralFeeParams { fee: 124 };
    schedule
        .parameters
        .insert(FeeParameters::BidCollateral(new_bid_fee.clone()));
    let fee = schedule.calculate_fee(&BidCollateralOperation::default()).unwrap();
    assert_eq!(new_bid_fee.fee as i64, fee.amount.get());

    let fee = schedule.calculate_fee(&FillOrderOperation::default()).unwrap();
    assert_eq!(0, fee.amount.get());
    let fee = schedule.calculate_fee(&ExecuteBidOperation::default()).unwrap();
    assert_eq!(0, fee.amount.get());
    let _ = CallOrderUpdateOperation::default();
}

/// `fee_tests/sub_asset_creation_fee_test`: a sub-asset's creation fee uses
/// the long-symbol fee, or the sub-asset creation fee when it is enabled.
#[test]
fn sub_asset_creation_fee_test() {
    use fc_io::raw::pack_size;
    use protocol::asset::asset_ops::{
        calculate_data_fee, AssetCreateFeeParams, AssetCreateOperation,
    };
    use protocol::asset::fee_schedule::{FeeParameters, FeeSchedule};
    use protocol::auth::account::AccountTransferFeeParams;
    use protocol::ops::misc::TicketCreateFeeParams;

    let mut schedule = FeeSchedule::default();
    let default_ac_fee = AssetCreateFeeParams::default();
    let mut op = AssetCreateOperation::default();
    op.symbol = "TEST.SUB".to_string();
    let op_size = pack_size(&op).unwrap() as u64;

    // The default schedule: the long-symbol fee plus the data fee.
    let mut expected_data_fee =
        calculate_data_fee(op_size, u64::from(default_ac_fee.price_per_kbyte)).unwrap();
    let mut expected_fee = default_ac_fee.long_symbol + expected_data_fee;
    let fee = schedule.calculate_fee(&op).unwrap();
    assert_eq!(fee.amount.get() as u64, expected_fee);

    let ac_fee = AssetCreateFeeParams {
        long_symbol: 100_100,
        symbol4: 2_000_200,
        symbol3: 30_000_300,
        price_per_kbyte: 1050,
    };
    schedule
        .parameters
        .insert(FeeParameters::AssetCreate(ac_fee.clone()));
    expected_data_fee = calculate_data_fee(op_size, u64::from(ac_fee.price_per_kbyte)).unwrap();
    expected_fee = ac_fee.long_symbol + expected_data_fee;
    let fee = schedule.calculate_fee(&op).unwrap();
    assert_eq!(fee.amount.get() as u64, expected_fee);

    // Without the sub-asset creation fee enabled, nothing changes.
    let at_fee = AccountTransferFeeParams { fee: 5500 };
    schedule
        .parameters
        .insert(FeeParameters::AccountTransfer(at_fee.clone()));
    let fee = schedule.calculate_fee(&op).unwrap();
    assert_eq!(fee.amount.get() as u64, expected_fee);

    // With it (the ticket_create parameter present), the account transfer fee
    // is added to the data fee.
    schedule
        .parameters
        .insert(FeeParameters::TicketCreate(TicketCreateFeeParams::default()));
    expected_fee = at_fee.fee + expected_data_fee;
    let fee = schedule.calculate_fee(&op).unwrap();
    assert_eq!(fee.amount.get() as u64, expected_fee);
}

/// `fee_tests/issue_433_test`: an asset creation paid in a UIA whose fee pool
/// funds the conversion.
#[test]
fn issue_433_test() {
    use protocol::asset::asset_ops::{AssetCreateOperation, AssetFundFeePoolOperation};
    use protocol::asset::asset_ops::AssetCreateFeeParams;
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("issue_433_test", "fee_tests");
    actors!(fixture, alice);
    let alice_key = alice.private_key.clone();
    let core = AssetId::default();
    let core_prec = 10i64.pow(u32::from(fixture.db.get_core_asset().precision));
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1_000_000 * core_prec, core))
        .unwrap();
    let myusd = fixture
        .create_user_issued_asset_with(
            "MYUSD",
            alice.id,
            0,
            Price::new(
                Asset::new(1, AssetId::new(1).unwrap()),
                Asset::new(1, core),
            ),
            2,
            0,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.issue_uia(alice.id, Asset::new(2_000_000_000, myusd)).unwrap();
    fixture.enable_fees().unwrap();

    let fees = fixture
        .db
        .get_global_properties()
        .parameters
        .get_current_fees()
        .clone();
    let create_fees = fees.get::<AssetCreateFeeParams>().unwrap().clone();
    // Fund the fee pool with five long-symbol fees.
    let pool = AssetFundFeePoolOperation {
        from_account: alice.id,
        asset_id: myusd,
        amount: fc_base::safe::Safe::new(5 * create_fees.long_symbol as i64),
        ..AssetFundFeePoolOperation::default()
    };
    fixture.push_operation_void(Operation::AssetFundFeePool(pool)).unwrap();

    // The fee is paid in MYUSD, an odd amount (issue 433 rounds it).
    let mut op = AssetCreateOperation::default();
    op.issuer = alice.id;
    op.symbol = "ALICE".to_string();
    op.common_options.core_exchange_rate = Price::new(
        Asset::new(1, core),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    op.fee = Asset::new(
        ((create_fees.long_symbol + u64::from(create_fees.price_per_kbyte)) & !1) as i64,
        myusd,
    );
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::AssetCreate(op)];
    fixture.set_expiration();
    fixture.sign(&alice_key);
    fixture.push_transaction_with(0).unwrap();
    fixture.verify_asset_supplies().unwrap();
}

/// `fee_tests/issue_433_indirect_test`: the same odd MYUSD fee as
/// `issue_433_test`, but the asset creation goes through an approved
/// proposal.
#[test]
fn issue_433_indirect_test() {
    use parity_vectors::actors;
    use protocol::asset::asset_ops::{AssetCreateFeeParams, AssetCreateOperation, AssetFundFeePoolOperation};
    use protocol::core::operations::{OpWrapper, Operation};
    use protocol::core::proposal::{
        ProposalCreateFeeParams, ProposalCreateOperation, ProposalUpdateFeeParams,
        ProposalUpdateOperation,
    };
    use protocol::types::ids::{AssetId, ProposalId};

    let mut fixture = DatabaseFixture::for_test("issue_433_indirect_test", "fee_tests");
    actors!(fixture, alice);
    let alice_key = alice.private_key.clone();
    let core = AssetId::default();
    let core_prec = 10i64.pow(u32::from(fixture.db.get_core_asset().precision));
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1_000_000 * core_prec, core))
        .unwrap();
    let myusd = fixture
        .create_user_issued_asset_with(
            "MYUSD",
            alice.id,
            0,
            Price::new(
                Asset::new(1, AssetId::new(1).unwrap()),
                Asset::new(1, core),
            ),
            2,
            0,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.issue_uia(alice.id, Asset::new(2_000_000_000, myusd)).unwrap();
    fixture.enable_fees().unwrap();

    let fees = fixture
        .db
        .get_global_properties()
        .parameters
        .get_current_fees()
        .clone();
    let create_fees = fees.get::<AssetCreateFeeParams>().unwrap().clone();
    let pool = AssetFundFeePoolOperation {
        from_account: alice.id,
        asset_id: myusd,
        amount: fc_base::safe::Safe::new(5 * create_fees.long_symbol as i64),
        ..AssetFundFeePoolOperation::default()
    };
    fixture.push_operation_void(Operation::AssetFundFeePool(pool)).unwrap();

    // The proposed asset creation, paying the odd MYUSD fee.
    let mut create = AssetCreateOperation::default();
    create.issuer = alice.id;
    create.symbol = "ALICE".to_string();
    create.common_options.core_exchange_rate = Price::new(
        Asset::new(1, core),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    create.fee = Asset::new(
        ((create_fees.long_symbol + u64::from(create_fees.price_per_kbyte)) & !1) as i64,
        myusd,
    );

    let proposal_fees = fees.get::<ProposalCreateFeeParams>().unwrap().clone();
    let mut proposal = ProposalCreateOperation {
        fee_paying_account: alice.id,
        proposed_ops: vec![OpWrapper {
            op: Operation::AssetCreate(create),
        }],
        expiration_time: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 86_400,
        ),
        ..ProposalCreateOperation::default()
    };
    proposal.fee = Asset::new(
        (proposal_fees.fee + u64::from(proposal_fees.price_per_kbyte)) as i64,
        core,
    );
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
    fixture.set_expiration();
    fixture.sign(&alice_key);
    let processed = fixture.push_transaction_with(0).unwrap();
    let proposal_id = match processed.operation_results.first().unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => ProposalId::from_object_id(*id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };

    // Alice approves it, which executes it.
    let update_fees = fees.get::<ProposalUpdateFeeParams>().unwrap().clone();
    let mut update = ProposalUpdateOperation {
        proposal: proposal_id,
        fee_paying_account: alice.id,
        ..ProposalUpdateOperation::default()
    };
    update.active_approvals_to_add.insert(alice.id);
    update.fee = Asset::new(
        (update_fees.fee + u64::from(update_fees.price_per_kbyte)) as i64,
        core,
    );
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::ProposalUpdate(update)];
    fixture.set_expiration();
    fixture.sign(&alice_key);
    fixture.push_transaction_with(0).unwrap();
    fixture.verify_asset_supplies().unwrap();
}

/// `fee_tests/issue_429_test`: an even and an odd asset-creation fee are both
/// accepted, before and after the core-429 hardfork.
#[test]
fn issue_429_test() {
    use parity_vectors::actors;
    use protocol::asset::asset_ops::{AssetCreateFeeParams, AssetCreateOperation};
    use protocol::core::operations::Operation;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("issue_429_test", "fee_tests");
    actors!(fixture, alice);
    let alice_key = alice.private_key.clone();
    let core_prec = 10i64.pow(u32::from(fixture.db.get_core_asset().precision));
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1_000_000 * core_prec, AssetId::default()))
        .unwrap();
    fixture.enable_fees().unwrap();
    let fees = fixture
        .db
        .get_global_properties()
        .parameters
        .get_current_fees()
        .clone();
    let create_fees = fees.get::<AssetCreateFeeParams>().unwrap().clone();
    let even = ((create_fees.long_symbol + u64::from(create_fees.price_per_kbyte)) & !1) as i64;
    let odd = ((create_fees.long_symbol + u64::from(create_fees.price_per_kbyte)) | 1) as i64;

    let create = |fixture: &mut DatabaseFixture,
                  symbol: &str,
                  fee: i64,
                  key: &platform_crypto::ecc::PrivateKey| {
        let mut op = AssetCreateOperation::default();
        op.issuer = alice.id;
        op.symbol = symbol.to_string();
        op.common_options.core_exchange_rate = Price::new(
            Asset::new(1, AssetId::default()),
            Asset::new(1, AssetId::new(1).unwrap()),
        );
        op.fee = Asset::new(fee, AssetId::default());
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::AssetCreate(op)];
        fixture.set_expiration();
        fixture.sign(key);
        fixture.push_transaction_with(0).unwrap();
        fixture.verify_asset_supplies().unwrap();
    };

    create(&mut fixture, "ALICE", even, &alice_key);
    create(&mut fixture, "ALICE.ODD", odd, &alice_key);

    // After the hardfork an odd fee is still accepted.
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_429_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    create(&mut fixture, "ALICE.ODDER", odd, &alice_key);
}

/// `fee_tests/fee_change_test`: a committee proposal can not change the fee
/// schedule before the head time allows it, and does after an approval and
/// the maintenance interval.
#[test]
fn fee_change_test() {
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use protocol::asset::fee_schedule::FeeSchedule;
    use protocol::ops::transfer::TransferFeeParams;
    use protocol::core::operations::Operation;
    use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
    use protocol::ops::governance::CommitteeMemberUpdateGlobalParametersOperation;
    use protocol::types::config::TEMP_ACCOUNT;
    use protocol::types::ids::ProposalId;

    let mut fixture = DatabaseFixture::for_test("fee_change_test", "fee_tests");
    let check_zero_fees = |fixture: &DatabaseFixture| {
        let fees = fixture.db.get_global_properties().parameters.get_current_fees();
        assert_eq!(fees.scale, 0);
        assert!(!fees.parameters.is_empty());
        assert_eq!(fees.get::<TransferFeeParams>().unwrap().fee, 0);
    };
    check_zero_fees(&fixture);

    let make_proposal = |fixture: &DatabaseFixture| {
        let parameters = fixture.db.get_global_properties().parameters.clone();
        let mut cop = ProposalCreateOperation::committee_proposal(&parameters, fixture.db.head_block_time());
        cop.fee_paying_account = TEMP_ACCOUNT;
        cop.expiration_time = chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch()
                + cop.review_period_seconds.unwrap()
                + 10,
        );
        // The C++ copies the current parameters; the operation's default
        // parameters are the same genesis values, and only the fees differ.
        let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
        cmuop.new_parameters.current_fees = Some(FeeSchedule::get_default());
        cop.proposed_ops.push(protocol::core::operations::OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        cop
    };

    // Too early: the proposal is rejected.
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::ProposalCreate(make_proposal(&fixture))];
    assert!(fixture.push_transaction_with(SKIP_ALL).is_err());
    fixture.trx_clear();
    check_zero_fees(&fixture);

    // Advance close to the maximum block time.
    let maximum = u32::MAX;
    let lifetime = u32::from(fixture.db.get_global_properties().parameters.maximum_proposal_lifetime);
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(maximum - 86_400 - lifetime),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    check_zero_fees(&fixture);

    // Now it is accepted.
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::ProposalCreate(make_proposal(&fixture))];
    let processed = fixture.push_transaction_with(SKIP_ALL).unwrap();
    fixture.trx_clear();
    let proposal_id = match processed.operation_results.first().unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => ProposalId::from_object_id(*id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };
    check_zero_fees(&fixture);

    // Approve it with the first eight init accounts.
    let mut update = ProposalUpdateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        proposal: proposal_id,
        ..ProposalUpdateOperation::default()
    };
    for name in ["init0", "init1", "init2", "init3", "init4", "init5", "init6", "init7"] {
        update
            .active_approvals_to_add
            .insert(parity_vectors::genesis::account_by_name(&fixture.db, name).unwrap());
    }
    fixture.trx.operations = vec![Operation::ProposalUpdate(update)];
    fixture.push_transaction_with(SKIP_ALL).unwrap();
    check_zero_fees(&fixture);

    // After the proposal's expiration and the maintenance the fees change.
    let expiration = fixture
        .db
        .get::<chain_core::proposal::ProposalObject>(proposal_id.to_object_id())
        .unwrap()
        .expiration_time;
    fixture
        .generate_blocks_until(chain_core::helpers::TimePointSec::new(expiration.sec_since_epoch() + 5), true, SKIP_ALL)
        .unwrap();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.generate_block();

    let fees = fixture.db.get_global_properties().parameters.get_current_fees();
    assert_eq!(fees.scale, protocol::types::config::HUNDRED_PERCENT as u32);
    assert!(!fees.parameters.is_empty());
    assert_eq!(fees.get::<TransferFeeParams>().unwrap().fee, TransferFeeParams::default().fee);
    assert_ne!(TransferFeeParams::default().fee, 0);
}

/// `fee_tests/fee_refund_test`: deferred limit-order fees and their refunds on
/// update/cancel across the hardfork boundaries 445 and core-1604.
#[test]
fn fee_refund_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::market::{
        LimitOrderCancelFeeParams, LimitOrderCreateFeeParams, LimitOrderUpdateFeeParams,
    };
    use protocol::types::ids::LimitOrderId;

    use crate::helpers::{create_sell_order, create_uia};

    let core = AssetId::default();
    let alice_b0 = 1_000_000;
    let bob_b0 = 1_000_000;
    let order_create_fee: i64 = 537;
    let order_update_fee: i64 = 437;
    let order_cancel_fee: i64 = 129;
    let update_net_fee = order_cancel_fee * order_update_fee / order_create_fee;

    for i in 0..5 {
        let mut fixture = DatabaseFixture::for_test("fee_refund_test", "fee_tests");
        if i >= 2 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_core_1604_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        } else if i >= 1 {
            fixture
                .generate_blocks_until(chain_core::hardfork::hardfork_445_time(), true, SKIP_ALL)
                .unwrap();
            fixture.generate_block();
        }
        fixture.set_expiration();
        actors!(fixture, alice, bob, izzy);
        fixture.transfer(AccountId::default(), alice.id, Asset::new(alice_b0, core)).unwrap();
        fixture.transfer(AccountId::default(), bob.id, Asset::new(bob_b0, core)).unwrap();
        let usd = create_uia(&mut fixture, "IZZYUSD", izzy.id, 1 /* charge_market_fee */).unwrap();
        fixture.issue_uia(alice.id, Asset::new(alice_b0, usd)).unwrap();
        fixture.issue_uia(bob.id, Asset::new(bob_b0, usd)).unwrap();
        fixture.generate_block();

        fixture.enable_fees().unwrap();
        fixture
            .change_fees(
                &[
                    FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: order_create_fee as u64 }),
                    FeeParameters::LimitOrderUpdate(LimitOrderUpdateFeeParams { fee: order_update_fee as u64 }),
                    FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: order_cancel_fee as u64 }),
                ],
                None,
            )
            .unwrap();
        fixture.set_expiration();
        let bal = |fixture: &DatabaseFixture, who: AccountId, asset: AssetId| fixture.db.get_balance(who, asset).unwrap().amount.get();
        let check = |fixture: &DatabaseFixture, ac, au, bc, bu| {
            assert_eq!(bal(fixture, alice.id, core), ac, "i={i}: alice core");
            assert_eq!(bal(fixture, alice.id, usd), au, "i={i}: alice usd");
            assert_eq!(bal(fixture, bob.id, core), bc, "i={i}: bob core");
            assert_eq!(bal(fixture, bob.id, usd), bu, "i={i}: bob usd");
        };

        let ao1 = create_sell_order(&mut fixture, alice.id, Asset::new(1000, core), Asset::new(1000, usd), maximum_time(), Price::unit_price(core)).unwrap();
        let bo1 = create_sell_order(&mut fixture, bob.id, Asset::new(500, usd), Asset::new(1000, core), maximum_time(), Price::unit_price(core)).unwrap();
        check(&fixture, alice_b0 - 1000 - order_create_fee, alice_b0, bob_b0 - order_create_fee, bob_b0 - 500);

        let mut bob_update_fees = 0;
        if i == 2 {
            fixture.update_limit_order(LimitOrderId::from_object_id(bo1).unwrap(), None, Some(Asset::new(100, usd)), None).unwrap();
            bob_update_fees += update_net_fee;
            check(&fixture, alice_b0 - 1000 - order_create_fee, alice_b0, bob_b0 - bob_update_fees - order_update_fee, bob_b0 - 600);
        }
        let cancel_net_fee = if fixture.db.head_block_time() > chain_core::hardfork::hardfork_445_time() {
            order_cancel_fee
        } else {
            order_create_fee + order_cancel_fee
        };
        let bo1_obj = fixture.db.get::<chain_core::market::LimitOrderObject>(bo1).unwrap().clone();
        fixture.cancel_limit_order(&bo1_obj).unwrap();
        check(&fixture, alice_b0 - 1000 - order_create_fee, alice_b0, bob_b0 - bob_update_fees - cancel_net_fee, bob_b0);
        let ao1_obj = fixture.db.get::<chain_core::market::LimitOrderObject>(ao1).unwrap().clone();
        fixture.cancel_limit_order(&ao1_obj).unwrap();
        check(&fixture, alice_b0 - cancel_net_fee, alice_b0, bob_b0 - bob_update_fees - cancel_net_fee, bob_b0);

        let ao2 = create_sell_order(&mut fixture, alice.id, Asset::new(1000, core), Asset::new(200, usd), maximum_time(), Price::unit_price(core)).unwrap();
        let mut alice_update_fees = order_create_fee;
        let mut alice_update_amounts = 0;
        if i == 3 {
            fixture.update_limit_order(LimitOrderId::from_object_id(ao2).unwrap(), None, Some(Asset::new(100, core)), None).unwrap();
            alice_update_fees = update_net_fee + order_update_fee;
            alice_update_amounts = 100;
            check(&fixture, alice_b0 - cancel_net_fee - alice_update_fees - 1000 - alice_update_amounts, alice_b0, bob_b0 - bob_update_fees - cancel_net_fee, bob_b0);
        }
        assert!(create_sell_order(&mut fixture, bob.id, Asset::new(100, usd), Asset::new(500, core), maximum_time(), Price::unit_price(core)).is_none());
        check(&fixture, alice_b0 - cancel_net_fee - alice_update_fees - 1000 - alice_update_amounts, alice_b0 + 100,
              bob_b0 - bob_update_fees - cancel_net_fee - order_create_fee + 500, bob_b0 - 100);
        if i == 4 {
            fixture.update_limit_order(LimitOrderId::from_object_id(ao2).unwrap(), None, Some(Asset::new(100, core)), None).unwrap();
            check(&fixture, alice_b0 - cancel_net_fee - alice_update_fees - 1000 - alice_update_amounts - order_update_fee - 100, alice_b0 + 100,
                  bob_b0 - bob_update_fees - cancel_net_fee - order_create_fee + 500, bob_b0 - 100);
        }
        let ao2_obj = fixture.db.get::<chain_core::market::LimitOrderObject>(ao2).unwrap().clone();
        fixture.cancel_limit_order(&ao2_obj).unwrap();
        check(&fixture, alice_b0 - cancel_net_fee - alice_update_fees - 500 - order_cancel_fee, alice_b0 + 100,
              bob_b0 - bob_update_fees - cancel_net_fee - order_create_fee + 500, bob_b0 - 100);
        fixture.generate_block();
    }
}



/// `fee_tests/cashback_test`: fee distribution through the registrar, referrer
/// and lifetime-member chains, including vesting cashback.
#[test]
fn cashback_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::keys;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::auth::account::{AccountCreateOperation, AccountUpgradeOperation};
    use protocol::types::ids::{AccountId, AssetId};
    use std::collections::BTreeMap;

    use crate::helpers::upgrade_to_lifetime_member;

    #[derive(Clone, Copy, Default)]
    struct ActorState {
        bal: i64,
        vcb: i64,
        ucb: i64,
        ubal: i64,
        ref_pct: u64,
    }
    let mut fixture = DatabaseFixture::for_test("cashback_test", "fee_tests");
    actors!(fixture, life, rog);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_555_time(), true, SKIP_ALL)
        .unwrap();
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_563_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    let core = AssetId::default();
    let mut state: BTreeMap<AccountId, ActorState> = BTreeMap::new();
    let mut keys_map: BTreeMap<AccountId, platform_crypto::ecc::PrivateKey> = BTreeMap::new();
    state.insert(life.id, ActorState { bal: 100_000_000, ..Default::default() });
    state.insert(rog.id, ActorState { bal: 100_000_000, ..Default::default() });
    keys_map.insert(life.id, life.private_key.clone());
    keys_map.insert(rog.id, rog.private_key.clone());
    fixture.transfer(AccountId::default(), life.id, Asset::new(100_000_000, core)).unwrap();
    fixture.transfer(AccountId::default(), rog.id, Asset::new(100_000_000, core)).unwrap();
    upgrade_to_lifetime_member(&mut fixture, life.id);
    upgrade_to_lifetime_member(&mut fixture, rog.id);
    let schedule = fixture.db.current_fee_schedule().clone();
    let xfer_fee = schedule.get::<protocol::ops::transfer::TransferFeeParams>().unwrap().fee as i64;
    let upg_fees = schedule.get::<protocol::auth::account::AccountUpgradeFeeParams>().unwrap();
    let upg_an_fee = upg_fees.membership_annual_fee as i64;
    let upg_lt_fee = upg_fees.membership_lifetime_fee as i64;
    let p100 = 10_000u64;
    let network_pct = 2000u64;
    let lt_pct = 3750u64;
    let pct = |percentages: &[u64], val: i64| -> i64 {
        let mut result = val as u128;
        for p in percentages {
            result = result * (*p as u128) / 10_000;
        }
        result as i64
    };
    let audit = |fixture: &DatabaseFixture, state: &BTreeMap<AccountId, ActorState>, phase: &str| {
        for (who, want) in state {
            let core_balance = fixture.db.get_balance(*who, core).unwrap().amount.get();
            assert_eq!(core_balance, want.bal, "{phase}: balance of {who}");
            let account = fixture.db.get::<chain_core::account::AccountObject>(who.to_object_id()).unwrap();
            let stats = fixture.db.get::<chain_core::account::AccountStatisticsObject>(
                account.statistics.to_object_id()
            ).unwrap();
            assert_eq!(stats.pending_vested_fees, want.vcb, "{phase}: vcb of {who}");
            assert_eq!(stats.pending_fees, want.ucb, "{phase}: ucb of {who}");
            let vb = account.cashback_vb
                .and_then(|id| fixture.db.get::<chain_core::vesting::VestingBalanceObject>(id.to_object_id()).ok())
                .map(|v| v.balance.amount.get())
                .unwrap_or(0);
            assert_eq!(vb, want.ubal, "{phase}: vbo of {who}");
        }
    };
    let push_op = |fixture: &mut DatabaseFixture, op: Operation, key: &platform_crypto::ecc::PrivateKey| {
        fixture.trx_clear();
        fixture.trx.operations = vec![op];
        fixture.set_expiration();
        fixture.sign(key);
        fixture.push_transaction_with(SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES).unwrap();
        fixture.trx_clear();
    };
    let register = |fixture: &mut DatabaseFixture,
                    name: &str,
                    registrar: AccountId,
                    referrer: AccountId,
                    referrer_percent: u16,
                    state: &mut BTreeMap<AccountId, ActorState>,
                    keys_map: &mut BTreeMap<AccountId, platform_crypto::ecc::PrivateKey>| -> AccountId {
        let priv_key = keys::generate_private_key(name);
        let pub_key = keys::public_key_of(&priv_key);
        let mut op = fixture.make_account_with(name, registrar, referrer, referrer_percent, pub_key);
        let fee = fixture.db.current_fee_schedule().calculate_fee(&op).unwrap().amount.get();
        op.fee = protocol::auth::compat::Asset::new(fee, core);
        let reg_key = keys_map.get(&registrar).unwrap().clone();
        push_op(fixture, Operation::AccountCreate(op), &reg_key);
        // The newly created account is the last one in the account index.
        let id = *fixture.db.get_index_type::<chain_core::account::AccountIndex>().unwrap().indices().primary_ids_in_order().last().unwrap();
        let who = AccountId::from_object_id(id).unwrap();
        let reg = state.get_mut(&registrar).unwrap();
        reg.bal -= fee;
        reg.vcb += fee;
        state.insert(who, ActorState { ref_pct: referrer_percent as u64, ..Default::default() });
        keys_map.insert(who, priv_key);
        who
    };
    let transfer = |fixture: &mut DatabaseFixture, from: AccountId, to: AccountId, amount: i64, state: &mut BTreeMap<AccountId, ActorState>, keys_map: &BTreeMap<AccountId, platform_crypto::ecc::PrivateKey>| {
        let op = protocol::ops::transfer::TransferOperation {
            from, to, amount: Asset::new(amount, core), fee: Asset::new(xfer_fee, core),
            ..Default::default()
        };
        let key = keys_map.get(&from).unwrap().clone();
        push_op(fixture, Operation::Transfer(op), &key);
        let s = state.get_mut(&from).unwrap();
        s.bal -= amount + xfer_fee;
        s.vcb += xfer_fee;
        state.entry(to).or_default().bal += amount;
    };
    let upgrade = |fixture: &mut DatabaseFixture, who: AccountId, lifetime: bool, state: &mut BTreeMap<AccountId, ActorState>, keys_map: &BTreeMap<AccountId, platform_crypto::ecc::PrivateKey>| {
        let fee = if lifetime { upg_lt_fee } else { upg_an_fee };
        let op = AccountUpgradeOperation {
            account_to_upgrade: who, upgrade_to_lifetime_member: lifetime, fee: protocol::auth::compat::Asset::new(fee, core),
            ..Default::default()
        };
        let key = keys_map.get(&who).unwrap().clone();
        push_op(fixture, Operation::AccountUpgrade(op), &key);
        let s = state.get_mut(&who).unwrap();
        s.bal -= fee;
        s.ucb += fee;
    };
    let maint = |fixture: &mut DatabaseFixture| {
        let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
        fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
        fixture.generate_block();
    };
    let settle_cashback = |state: &mut BTreeMap<AccountId, ActorState>, who: AccountId, splits: &[(AccountId, &[u64])]| {
        let entry = state.get_mut(&who).unwrap();
        let total = entry.ucb + entry.vcb;
        entry.ubal += pct(&[p100 - network_pct], total);
        entry.ucb = 0;
        entry.vcb = 0;
        for (dest, percentages) in splits {
            state.get_mut(dest).unwrap().ubal += pct(percentages, total);
        }
    };

    audit(&fixture, &state, "setup");
    let ann = register(&mut fixture, "ann", life.id, life.id, 7500, &mut state, &mut keys_map);
    audit(&fixture, &state, "register ann");
    transfer(&mut fixture, life.id, ann, 1_000_000, &mut state, &keys_map);
    audit(&fixture, &state, "fund ann");
    upgrade(&mut fixture, ann, false, &mut state, &keys_map);
    settle_cashback(&mut state, ann, &[
        (life.id, &[p100 - network_pct]),
        (life.id, &[p100 - network_pct, p100 - lt_pct, p100 - 7500]),
    ]);
    state.get_mut(&ann).unwrap().ucb = 0;
    state.get_mut(&ann).unwrap().vcb = 0;
    audit(&fixture, &state, "upgrade ann");

    let dumy = register(&mut fixture, "dumy", rog.id, life.id, 7500, &mut state, &mut keys_map);
    audit(&fixture, &state, "register dumy");
    let stud = register(&mut fixture, "stud", rog.id, ann, 8000, &mut state, &mut keys_map);
    audit(&fixture, &state, "register stud");
    transfer(&mut fixture, life.id, stud, 1_000_000, &mut state, &keys_map);
    audit(&fixture, &state, "fund stud");
    upgrade(&mut fixture, stud, true, &mut state, &keys_map);
    let ucb = state[&stud].ucb;
    state.get_mut(&life.id).unwrap().ubal += pct(&[p100 - network_pct, lt_pct], ucb);
    state.get_mut(&ann).unwrap().ubal += pct(&[p100 - network_pct, p100 - lt_pct, 8000], ucb);
    state.get_mut(&rog.id).unwrap().ubal += pct(&[p100 - network_pct, p100 - lt_pct, p100 - 8000], ucb);
    state.get_mut(&stud).unwrap().ucb = 0;
    audit(&fixture, &state, "upgrade stud");

    let pleb = register(&mut fixture, "pleb", rog.id, stud, 9500, &mut state, &mut keys_map);
    audit(&fixture, &state, "register pleb");
    let scud = register(&mut fixture, "scud", stud, ann, 8000, &mut state, &mut keys_map);
    audit(&fixture, &state, "register scud");
    fixture.generate_block();
    maint(&mut fixture);
    settle_cashback(&mut state, life.id, &[]);
    settle_cashback(&mut state, rog.id, &[]);
    settle_cashback(&mut state, ann, &[(life.id, &[p100 - network_pct, lt_pct]), (life.id, &[p100 - network_pct, p100 - lt_pct, p100 - 7500])]);
    settle_cashback(&mut state, stud, &[]);
    settle_cashback(&mut state, dumy, &[
        (life.id, &[p100 - network_pct, lt_pct]),
        (life.id, &[p100 - network_pct, p100 - lt_pct, 7500]),
        (rog.id, &[p100 - network_pct, p100 - lt_pct, p100 - 7500]),
    ]);
    settle_cashback(&mut state, scud, &[
        (life.id, &[p100 - network_pct, lt_pct]),
        (ann, &[p100 - network_pct, p100 - lt_pct, 8000]),
        (stud, &[p100 - network_pct, p100 - lt_pct, p100 - 8000]),
    ]);
    settle_cashback(&mut state, pleb, &[
        (stud, &[p100 - network_pct, lt_pct]),
        (stud, &[p100 - network_pct, p100 - lt_pct, 9500]),
        (rog.id, &[p100 - network_pct, p100 - lt_pct, p100 - 9500]),
    ]);
    audit(&fixture, &state, "maintenance 1");

    transfer(&mut fixture, stud, scud, 500_000, &mut state, &keys_map);
    audit(&fixture, &state, "transfer stud->scud");
    transfer(&mut fixture, scud, pleb, 400_000, &mut state, &keys_map);
    audit(&fixture, &state, "transfer scud->pleb");
    transfer(&mut fixture, pleb, dumy, 300_000, &mut state, &keys_map);
    audit(&fixture, &state, "transfer pleb->dumy");
    transfer(&mut fixture, dumy, rog.id, 200_000, &mut state, &keys_map);
    audit(&fixture, &state, "transfer dumy->rog");
    maint(&mut fixture);
    settle_cashback(&mut state, life.id, &[]);
    settle_cashback(&mut state, rog.id, &[]);
    settle_cashback(&mut state, ann, &[(life.id, &[p100 - network_pct, lt_pct]), (life.id, &[p100 - network_pct, p100 - lt_pct, p100 - 7500])]);
    settle_cashback(&mut state, stud, &[]);
    settle_cashback(&mut state, dumy, &[
        (life.id, &[p100 - network_pct, lt_pct]),
        (life.id, &[p100 - network_pct, p100 - lt_pct, 7500]),
        (rog.id, &[p100 - network_pct, p100 - lt_pct, p100 - 7500]),
    ]);
    settle_cashback(&mut state, scud, &[
        (life.id, &[p100 - network_pct, lt_pct]),
        (ann, &[p100 - network_pct, p100 - lt_pct, 8000]),
        (stud, &[p100 - network_pct, p100 - lt_pct, p100 - 8000]),
    ]);
    settle_cashback(&mut state, pleb, &[
        (stud, &[p100 - network_pct, lt_pct]),
        (stud, &[p100 - network_pct, p100 - lt_pct, 9500]),
        (rog.id, &[p100 - network_pct, p100 - lt_pct, p100 - 9500]),
    ]);
    audit(&fixture, &state, "maintenance 2");

    let ann_exp = fixture.db.get::<chain_core::account::AccountObject>(ann.to_object_id()).unwrap().membership_expiration_date;
    fixture.generate_blocks_until(ann_exp, true, SKIP_ALL).unwrap();
    fixture.generate_block();
    transfer(&mut fixture, scud, pleb, 10, &mut state, &keys_map);
    audit(&fixture, &state, "transfer scud->pleb 2");
    maint(&mut fixture);
    settle_cashback(&mut state, scud, &[
        (life.id, &[p100 - network_pct, lt_pct]),
        (life.id, &[p100 - network_pct, p100 - lt_pct, 8000]),
        (stud, &[p100 - network_pct, p100 - lt_pct, p100 - 8000]),
    ]);
    audit(&fixture, &state, "maintenance 3");
}

/// `fee_tests/stealth_fba_test`: the FBA/registrar/buyback setup with a
/// confidential (`transfer_to_blind`) operation. The C++ case has only
/// diagnostic `idump` output; this port asserts the operation is accepted.
#[test]
fn stealth_fba_test() {
    use parity_vectors::actors;
    use parity_vectors::database_fixture::SKIP_ALL;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::{AssetOptions, AssetUpdateOperation};
    use protocol::auth::authority::{Authority, AuthorityMember};
    use protocol::auth::compat::Hash256;
    use protocol::auth::confidential::{BlindOutput, Commitment, TransferToBlindOperation};
    use protocol::auth::special_authority::{SpecialAuthority, TopHoldersSpecialAuthority};
    use protocol::core::operations::Operation;
    use protocol::auth::account::{AccountCreateOperation, AccountUpdateOperation, AccountUpdateExt, BuybackAccountOptions};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;
    
    let mut fixture = DatabaseFixture::for_test("stealth_fba_test", "fee_tests");
    actors!(fixture, alice, bob, chloe, dan, izzy, philbin, tom);
    crate::helpers::upgrade_to_lifetime_member(&mut fixture, philbin.id);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_555_time(), true, SKIP_ALL)
        .unwrap();
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_563_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    let core = AssetId::default();
    let init_amount = 10_000_000 * 100_000;
    fixture.fund(izzy.id, Asset::new(init_amount, core)).unwrap();
    fixture.fund(chloe.id, Asset::new(init_amount, core)).unwrap();
    let flags = IssuerPermissions::DISABLE_CONFIDENTIAL
        | IssuerPermissions::TRANSFER_RESTRICTED
        | IssuerPermissions::OVERRIDE_AUTHORITY
        | IssuerPermissions::WHITE_LIST
        | IssuerPermissions::CHARGE_MARKET_FEE;
    let stealth = fixture.create_user_issued_asset_with(
        "STEALTH", izzy.id, flags,
        Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, core)),
        2, 100, Default::default(),
    ).unwrap();

    let update_asset = |fixture: &mut DatabaseFixture,
                        issuer: AccountId,
                        new_issuer: Option<AccountId>,
                        options: AssetOptions, key: &platform_crypto::ecc::PrivateKey| {
        let op = AssetUpdateOperation {
            issuer,
            asset_to_update: stealth,
            new_issuer,
            new_options: options,
            ..Default::default()
        };
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::AssetUpdate(op)];
        fixture.set_expiration();
        fixture.set_fees();
        fixture.sign(key);
        fixture.push_transaction_with(SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES).unwrap_or_else(|e| panic!("asset update failed: {e}"));
        fixture.trx_clear();
    };
    let mut opts = fixture.db.get::<chain_core::asset::AssetObject>(stealth.to_object_id()).unwrap().options.clone();
    opts.issuer_permissions = IssuerPermissions::CHARGE_MARKET_FEE;
    opts.flags = flags;
    update_asset(&mut fixture, izzy.id, None, opts, &izzy.private_key);
    let mut opts = fixture.db.get::<chain_core::asset::AssetObject>(stealth.to_object_id()).unwrap().options.clone();
    update_asset(&mut fixture, izzy.id, Some(tom.id), opts.clone(), &izzy.private_key);
    let mut first = opts.clone();
    first.issuer_permissions = first.flags | IssuerPermissions::CHARGE_MARKET_FEE;
    let mut second = first.clone();
    second.issuer_permissions = IssuerPermissions::CHARGE_MARKET_FEE;
    second.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    fixture.trx_clear();
    fixture.trx.operations = vec![
        Operation::AssetUpdate(AssetUpdateOperation { issuer: tom.id, asset_to_update: stealth, new_options: first, ..Default::default() }),
        Operation::AssetUpdate(AssetUpdateOperation { issuer: tom.id, asset_to_update: stealth, new_options: second, ..Default::default() }),
    ];
    fixture.set_expiration();
    fixture.set_fees();
    fixture.sign(&tom.private_key);
    fixture.push_transaction_with(SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES).unwrap();
    fixture.trx_clear();

    let mut bbo = BuybackAccountOptions::default();
    bbo.asset_to_buy = stealth;
    bbo.asset_to_buy_issuer = tom.id;
    bbo.markets.insert(core);
    let mut create = fixture.make_account("rex", parity_vectors::keys::generate_public_key("rex"));
    create.registrar = philbin.id;
    create.extensions.value.buyback_options = Some(bbo);
    create.owner = Authority::null_authority();
    create.active = Authority::null_authority();
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::AccountCreate(create)];
    fixture.set_expiration();
    fixture.set_fees();
    fixture.sign(&philbin.private_key);
    fixture.sign(&tom.private_key);
    fixture.push_transaction_with(SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES).unwrap();
    fixture.trx_clear();

    fixture.issue_uia(alice.id, Asset::new(1000, stealth)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(1000, stealth)).unwrap();
    let top2 = TopHoldersSpecialAuthority { num_top_holders: 2, asset: stealth };
    let op = AccountUpdateOperation {
        account: tom.id,
        extensions: protocol::auth::compat::Extension { value: AccountUpdateExt {
            active_special_authority: Some(SpecialAuthority::TopHolders(top2.clone())),
            owner_special_authority: Some(SpecialAuthority::TopHolders(top2)),
            ..Default::default()
        } },
        ..Default::default()
    };
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::AccountUpdate(op)];
    fixture.set_expiration();
    fixture.set_fees();
    fixture.sign(&tom.private_key);
    fixture.push_transaction_with(SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES).unwrap();
    fixture.trx_clear();

    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.fund(chloe.id, Asset::new(100_000, core)).unwrap();

    let blind_priv = platform_crypto::ecc::PrivateKey::from_bytes(&platform_crypto::sha256::Sha256::digest(b"chloe-key-privkey")).unwrap();
    let blind_pub = blind_priv.get_public_key();
    let secret = platform_crypto::sha256::Sha256::digest(b"chloe-key-secret");
    let nonce = platform_crypto::sha256::Sha256::digest(b"chloe-key-nonce");
    let blind = platform_crypto::pedersen::commit(&secret, 5000).unwrap();
    let proof = platform_crypto::rangeproof::sign(0, &blind, &secret, &nonce, 0, 0, 5000).unwrap();
    let output = BlindOutput {
        owner: Authority::from_members(1, &[(AuthorityMember::Key(protocol::auth::compat::PublicKey::new(blind_pub.serialize())), 1)]),
        commitment: Commitment(blind),
        range_proof: proof,
        stealth_memo: None,
    };
    let op = TransferToBlindOperation {
        from: chloe.id,
        amount: protocol::auth::compat::Asset::new(5000, core),
        blinding_factor: Hash256(platform_crypto::pedersen::blind_sum(&[secret], 1).unwrap()),
        outputs: vec![output],
        fee: protocol::auth::compat::Asset::new(1000, core),
        ..Default::default()
    };
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::TransferToBlind(op)];
    fixture.set_expiration();
    fixture.sign(&chloe.private_key);
    fixture.push_transaction_with(SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES).unwrap();
    fixture.trx_clear();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
}




/// `fee_tests/hf445_fee_refund_cross_test`: orders created before hardfork 445
/// expire or are cancelled after it, exercising deferred fee refunds.
#[test]
fn hf445_fee_refund_cross_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::market::{LimitOrderCancelFeeParams, LimitOrderCreateFeeParams};
    use protocol::ops::transfer::TransferFeeParams;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::{create_sell_order, create_uia, fund_fee_pool};

    let mut fixture = DatabaseFixture::for_test("hf445_fee_refund_cross_test", "fee_tests");
    fixture.set_expiration();
    actors!(fixture, alice, bob, izzy);
    let core = AssetId::default();
    let alice_b0 = 1_000_000;
    let bob_b0 = 1_000_000;
    let pool_0 = 100_000;
    fixture.transfer(AccountId::default(), alice.id, Asset::new(alice_b0, core)).unwrap();
    fixture.transfer(AccountId::default(), bob.id, Asset::new(bob_b0, core)).unwrap();
    let usd = create_uia(&mut fixture, "IZZYUSD", izzy.id, 1).unwrap();
    fixture.issue_uia(alice.id, Asset::new(alice_b0, usd)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(bob_b0, usd)).unwrap();
    fixture.fund(izzy.id, Asset::new(100_000, core)).unwrap();
    fund_fee_pool(&mut fixture, izzy.id, usd, pool_0);
    let skip = SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK;
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    let order_create_fee: i64 = 537;
    let order_cancel_fee: i64 = 129;
    let new_fees = [
        FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: order_create_fee as u64 }),
        FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: order_cancel_fee as u64 }),
        FeeParameters::Transfer(TransferFeeParams { fee: 0, price_per_kbyte: 0, ..Default::default() }),
    ];
    fixture.enable_fees().unwrap();
    fixture.change_fees(&new_fees, None).unwrap();
    fixture.set_expiration();
    let params = fixture.db.get_global_properties().parameters.clone();
    let exp = chain_core::helpers::TimePointSec::new(
        chain_core::hardfork::hardfork_445_time().sec_since_epoch()
            + u32::from(params.block_interval) * (u32::from(params.maintenance_skip_slots) + 1) * 3,
    );
    let exp2 = chain_core::helpers::TimePointSec::new(
        chain_core::hardfork::hardfork_445_time().sec_since_epoch()
            + u32::from(params.block_interval) * (u32::from(params.maintenance_skip_slots) + 1) * 13,
    );
    let cer = Price::new(Asset::new(1, core), Asset::new(1, usd));
    let alice_bc = std::cell::Cell::new(alice_b0);
    let alice_bu = std::cell::Cell::new(alice_b0);
    let bob_bc = std::cell::Cell::new(bob_b0);
    let bob_bu = std::cell::Cell::new(bob_b0);
    let pool_b = std::cell::Cell::new(pool_0);
    let accum_b = std::cell::Cell::new(0);
    let check = |fixture: &DatabaseFixture, phase: &str| {
        assert_eq!(fixture.db.get_balance(alice.id, core).unwrap().amount.get(), alice_bc.get(), "{phase}: alice core");
        assert_eq!(fixture.db.get_balance(alice.id, usd).unwrap().amount.get(), alice_bu.get(), "{phase}: alice usd");
        assert_eq!(fixture.db.get_balance(bob.id, core).unwrap().amount.get(), bob_bc.get(), "{phase}: bob core");
        assert_eq!(fixture.db.get_balance(bob.id, usd).unwrap().amount.get(), bob_bu.get(), "{phase}: bob usd");
        let dyn_data = fixture.db.get::<chain_core::asset::AssetDynamicDataObject>(
            fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id()
        ).unwrap();
        assert_eq!(dyn_data.fee_pool, pool_b.get(), "{phase}: fee pool");
        assert_eq!(dyn_data.accumulated_fees, accum_b.get(), "{phase}: accumulated");
    };
    let order = |fixture: &mut DatabaseFixture,
                 who: AccountId, sell: Asset, recv: Asset, expiration: chain_core::helpers::TimePointSec,
                 fee_rate: Price| -> LimitOrderId {
        LimitOrderId::from_object_id(
            create_sell_order(fixture, who, sell, recv, expiration, fee_rate).unwrap()
        ).unwrap()
    };
    let cancel = |fixture: &mut DatabaseFixture, id: LimitOrderId| {
        let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(id.to_object_id()).unwrap().clone();
        fixture.cancel_limit_order(&obj).unwrap();
    };

    let ao1_id = order(&mut fixture, alice.id, Asset::new(1000, core), Asset::new(100_000, usd), maximum_time(), Price::unit_price(core));
    let ao2_id = order(&mut fixture, alice.id, Asset::new(800, core), Asset::new(100_000, usd), exp, Price::unit_price(core));
    let bo1_id = order(&mut fixture, bob.id, Asset::new(1000, usd), Asset::new(100_000, core), maximum_time(), cer);
    let bo2_id = order(&mut fixture, bob.id, Asset::new(800, usd), Asset::new(100_000, core), exp, cer);
    alice_bc.set(alice_bc.get() - (order_create_fee * 2 + 1000 + 800));
    bob_bu.set(bob_bu.get() - (order_create_fee * 2 + 1000 + 800));
    pool_b.set(pool_b.get() - order_create_fee * 2);
    accum_b.set(accum_b.get() + order_create_fee * 2);
    let mut ao1_remain = 1000;
    let mut ao2_remain = 800;
    let mut bo1_remain = 1000;
    let mut bo2_remain = 800;
    check(&fixture, "ao1..bo2");

    let ao3_id = order(&mut fixture, alice.id, Asset::new(900, core), Asset::new(2700, usd), maximum_time(), Price::unit_price(core));
    assert!(create_sell_order(&mut fixture, bob.id, Asset::new(600, usd), Asset::new(200, core), maximum_time(), Price::unit_price(core)).is_none());
    alice_bc.set(alice_bc.get() - (order_create_fee + 900));
    alice_bu.set(alice_bu.get() + 600);
    bob_bc.set(bob_bc.get() - order_create_fee);
    bob_bu.set(bob_bu.get() - 600);
    bob_bc.set(bob_bc.get() + 200);
    let mut ao3_remain = 900 - 200;
    check(&fixture, "ao3");

    let ao4_id = order(&mut fixture, alice.id, Asset::new(700, core), Asset::new(1400, usd), exp, Price::unit_price(core));
    assert!(create_sell_order(&mut fixture, bob.id, Asset::new(200, usd), Asset::new(100, core), maximum_time(), Price::unit_price(core)).is_none());
    alice_bc.set(alice_bc.get() - (order_create_fee + 700));
    alice_bu.set(alice_bu.get() + 200);
    bob_bc.set(bob_bc.get() - order_create_fee);
    bob_bu.set(bob_bu.get() - 200);
    bob_bc.set(bob_bc.get() + 100);
    let mut ao4_remain = 700 - 100;
    check(&fixture, "ao4");

    let bo3_id = order(&mut fixture, bob.id, Asset::new(500, usd), Asset::new(1500, core), maximum_time(), cer);
    assert!(create_sell_order(&mut fixture, alice.id, Asset::new(450, core), Asset::new(150, usd), maximum_time(), Price::unit_price(core)).is_none());
    alice_bc.set(alice_bc.get() - (order_create_fee + 450));
    alice_bu.set(alice_bu.get() + 150);
    bob_bu.set(bob_bu.get() - (order_create_fee + 500));
    bob_bc.set(bob_bc.get() + 450);
    pool_b.set(pool_b.get() - order_create_fee);
    accum_b.set(accum_b.get() + order_create_fee);
    let mut bo3_remain = 500 - 150;
    check(&fixture, "bo3");

    let bo4_id = order(&mut fixture, bob.id, Asset::new(300, usd), Asset::new(600, core), exp, cer);
    assert!(create_sell_order(&mut fixture, alice.id, Asset::new(140, core), Asset::new(70, usd), maximum_time(), Price::unit_price(core)).is_none());
    alice_bc.set(alice_bc.get() - (order_create_fee + 140));
    alice_bu.set(alice_bu.get() + 70);
    bob_bu.set(bob_bu.get() - (order_create_fee + 300));
    bob_bc.set(bob_bc.get() + 140);
    pool_b.set(pool_b.get() - order_create_fee);
    accum_b.set(accum_b.get() + order_create_fee);
    let mut bo4_remain = 300 - 70;
    check(&fixture, "bo4");

    let ao5_id = order(&mut fixture, alice.id, Asset::new(606, core), Asset::new(909, usd), maximum_time(), Price::unit_price(core));
    alice_bc.set(alice_bc.get() - (order_create_fee + 606));
    let mut ao5_remain = 606;
    check(&fixture, "ao5");

    let ao6_id = order(&mut fixture, alice.id, Asset::new(333, core), Asset::new(444, usd), exp2, Price::unit_price(core));
    alice_bc.set(alice_bc.get() - (order_create_fee + 333));
    let mut ao6_remain = 333;
    check(&fixture, "ao6");

    let bo5_id = order(&mut fixture, bob.id, Asset::new(255, usd), Asset::new(408, core), maximum_time(), cer);
    bob_bu.set(bob_bu.get() - (order_create_fee + 255));
    pool_b.set(pool_b.get() - order_create_fee);
    accum_b.set(accum_b.get() + order_create_fee);
    let mut bo5_remain = 255;
    check(&fixture, "bo5");

    let bo6_id = order(&mut fixture, bob.id, Asset::new(127, usd), Asset::new(127, core), exp2, cer);
    bob_bu.set(bob_bu.get() - (order_create_fee + 127));
    pool_b.set(pool_b.get() - order_create_fee);
    accum_b.set(accum_b.get() + order_create_fee);
    let mut bo6_remain = 127;
    check(&fixture, "bo6");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_445_time(), true, skip)
        .unwrap();
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    fixture.generate_blocks_until(exp, true, skip).unwrap();
    alice_bc.set(alice_bc.get() + ao2_remain + ao4_remain);
    bob_bu.set(bob_bu.get() + bo2_remain + bo4_remain);
    check(&fixture, "expired exp");

    fixture.enable_fees().unwrap();
    fixture.change_fees(&new_fees, None).unwrap();
    fixture.set_expiration();
    cancel(&mut fixture, ao1_id);
    alice_bc.set(alice_bc.get() + ao1_remain - order_cancel_fee);
    check(&fixture, "cancel ao1");
    cancel(&mut fixture, ao3_id);
    alice_bc.set(alice_bc.get() + ao3_remain - order_cancel_fee);
    check(&fixture, "cancel ao3");
    cancel(&mut fixture, bo1_id);
    bob_bu.set(bob_bu.get() + bo1_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo1");
    cancel(&mut fixture, bo3_id);
    bob_bu.set(bob_bu.get() + bo3_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo3");

    assert!(create_sell_order(&mut fixture, bob.id, Asset::new(88, usd), Asset::new(66, core), maximum_time(), Price::unit_price(core)).is_none());
    alice_bu.set(alice_bu.get() + 88);
    bob_bc.set(bob_bc.get() - order_create_fee + 66);
    bob_bu.set(bob_bu.get() - 88);
    ao6_remain -= 66;
    check(&fixture, "fill ao6");
    assert!(create_sell_order(&mut fixture, alice.id, Asset::new(59, core), Asset::new(59, usd), maximum_time(), Price::unit_price(core)).is_none());
    alice_bc.set(alice_bc.get() - (order_create_fee + 59));
    alice_bu.set(alice_bu.get() + 59);
    bob_bc.set(bob_bc.get() + 59);
    bo6_remain -= 59;
    check(&fixture, "fill bo6");
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    fixture.generate_blocks_until(exp2, true, skip).unwrap();
    alice_bc.set(alice_bc.get() + ao6_remain);
    bob_bu.set(bob_bu.get() + bo6_remain);
    check(&fixture, "expired exp2");

    fixture.enable_fees().unwrap();
    fixture.change_fees(&new_fees, None).unwrap();
    fixture.set_expiration();
    assert!(create_sell_order(&mut fixture, bob.id, Asset::new(93, usd), Asset::new(62, core), maximum_time(), Price::unit_price(core)).is_none());
    alice_bu.set(alice_bu.get() + 93);
    bob_bc.set(bob_bc.get() - order_create_fee + 62);
    bob_bu.set(bob_bu.get() - 93);
    ao5_remain -= 62;
    check(&fixture, "fill ao5");
    assert!(create_sell_order(&mut fixture, alice.id, Asset::new(24, core), Asset::new(15, usd), maximum_time(), Price::unit_price(core)).is_none());
    alice_bc.set(alice_bc.get() - (order_create_fee + 24));
    alice_bu.set(alice_bu.get() + 15);
    bob_bc.set(bob_bc.get() + 24);
    bo5_remain -= 15;
    check(&fixture, "fill bo5");
    cancel(&mut fixture, ao5_id);
    alice_bc.set(alice_bc.get() + ao5_remain - order_cancel_fee);
    check(&fixture, "cancel ao5");
    cancel(&mut fixture, bo5_id);
    bob_bu.set(bob_bu.get() + bo5_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo5");
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "final");
}

/// Regression: a deferred non-core fee is refunded in CORE on cancel before 445.
#[test]
fn non_core_deferred_fee_refund_on_cancel() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::market::{LimitOrderCancelFeeParams, LimitOrderCreateFeeParams};
    use protocol::ops::transfer::TransferFeeParams;
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::{create_sell_order, create_uia, fund_fee_pool};

    let mut fixture = DatabaseFixture::for_test("non_core_deferred_fee_refund_on_cancel", "fee_tests");
    fixture.set_expiration();
    actors!(fixture, alice, bob, izzy);
    let core = AssetId::default();
    let init = 1_000_000;
    fixture.transfer(AccountId::default(), alice.id, Asset::new(init, core)).unwrap();
    fixture.transfer(AccountId::default(), bob.id, Asset::new(init, core)).unwrap();
    let usd = create_uia(&mut fixture, "IZZYUSD", izzy.id, 1).unwrap();
    fixture.issue_uia(alice.id, Asset::new(init, usd)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(init, usd)).unwrap();
    fixture.fund(izzy.id, Asset::new(100_000, core)).unwrap();
    fund_fee_pool(&mut fixture, izzy.id, usd, 100_000);
    let skip = SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK;
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    let create_fee: i64 = 537;
    let cancel_fee: i64 = 129;
    fixture.enable_fees().unwrap();
    fixture.change_fees(&[
        FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: create_fee as u64 }),
        FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: cancel_fee as u64 }),
        FeeParameters::Transfer(TransferFeeParams { fee: 0, price_per_kbyte: 0, ..Default::default() }),
    ], None).unwrap();
    fixture.set_expiration();
    let cer = Price::new(Asset::new(1, core), Asset::new(1, usd));
    let bo1 = LimitOrderId::from_object_id(create_sell_order(
        &mut fixture, bob.id, Asset::new(500, usd), Asset::new(1000, core), maximum_time(), cer,
    ).unwrap()).unwrap();
    let order = fixture.db.get::<chain_core::market::LimitOrderObject>(bo1.to_object_id()).unwrap().clone();
    assert_eq!(order.deferred_fee, 0);
    assert_eq!(order.deferred_paid_fee, Asset::default());
    fixture.cancel_limit_order(&order).unwrap();
    assert_eq!(fixture.db.get_balance(bob.id, core).unwrap().amount.get(), init - cancel_fee);
    assert_eq!(fixture.db.get_balance(bob.id, usd).unwrap().amount.get(), init - create_fee - 500 + 500);
    let dyn_data = fixture.db.get::<chain_core::asset::AssetDynamicDataObject>(
        fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id()
    ).unwrap();
    assert_eq!(dyn_data.fee_pool, 100_000 - create_fee);
    assert_eq!(dyn_data.accumulated_fees, create_fee);
}

/// `fee_tests/non_core_fee_refund_test`: deferred non-core fees on limit orders
/// created in CORE or USD, cancelled or expired, before and after hardfork 445.
#[test]
fn non_core_fee_refund_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::market::{LimitOrderCancelFeeParams, LimitOrderCreateFeeParams};
    use protocol::ops::transfer::TransferFeeParams;
    use protocol::types::ids::LimitOrderId;

    use crate::helpers::{create_sell_order, create_uia, fund_fee_pool};

    let mut fixture = DatabaseFixture::for_test("non_core_fee_refund_test", "fee_tests");
    fixture.set_expiration();
    actors!(fixture, alice, bob, izzy);
    let core = AssetId::default();
    let alice_b0: i64 = 1_000_000;
    let bob_b0: i64 = 1_000_000;
    let pool_0: i64 = 100_000;
    fixture.transfer(AccountId::default(), alice.id, Asset::new(alice_b0, core)).unwrap();
    fixture.transfer(AccountId::default(), bob.id, Asset::new(bob_b0, core)).unwrap();
    let usd = create_uia(&mut fixture, "IZZYUSD", izzy.id, 1).unwrap();
    fixture.issue_uia(alice.id, Asset::new(alice_b0, usd)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(bob_b0, usd)).unwrap();
    fund_fee_pool(&mut fixture, AccountId::default(), usd, pool_0);
    let order_create_fee: i64 = 537;
    let order_cancel_fee: i64 = 129;
    let skip = chain_core::database::Database::SKIP_WITNESS_SIGNATURE
        | chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES
        | chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK
        | chain_core::database::Database::SKIP_BLOCK_SIZE_CHECK
        | chain_core::database::Database::SKIP_TAPOS_CHECK
        | chain_core::database::Database::SKIP_MERKLE_CHECK;
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    let new_fees = [
        FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: order_create_fee as u64 }),
        FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: order_cancel_fee as u64 }),
        FeeParameters::Transfer(TransferFeeParams { fee: 0, price_per_kbyte: 0, ..Default::default() }),
    ];
    let committee = AccountId::default();
    let cer = Price::new(Asset::new(1, core), Asset::new(1, usd));
    let fee_check = |fixture: &DatabaseFixture, phase: &str, ac: i64, au: i64, bc: i64, bu: i64, pool: i64, accum: i64| {
        assert_eq!(fixture.db.get_balance(alice.id, core).unwrap().amount.get(), ac, "{phase}: alice core");
        assert_eq!(fixture.db.get_balance(alice.id, usd).unwrap().amount.get(), au, "{phase}: alice usd");
        assert_eq!(fixture.db.get_balance(bob.id, core).unwrap().amount.get(), bc, "{phase}: bob core");
        assert_eq!(fixture.db.get_balance(bob.id, usd).unwrap().amount.get(), bu, "{phase}: bob usd");
        let dyn_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id();
        let dyn_data = fixture.db.get::<chain_core::asset::AssetDynamicDataObject>(dyn_id).unwrap();
        assert_eq!(dyn_data.fee_pool, pool, "{phase}: fee pool");
        assert_eq!(dyn_data.accumulated_fees, accum, "{phase}: accumulated");
    };
    let drain_and_restore = |fixture: &mut DatabaseFixture,
                             ac: i64, au: i64, bc: i64, bu: i64,
                             blocks_generated: &mut u32| {
        fixture.transfer(alice.id, committee, Asset::new(ac, core)).unwrap();
        fixture.transfer(alice.id, committee, Asset::new(au, usd)).unwrap();
        fixture.transfer(bob.id, committee, Asset::new(bc, core)).unwrap();
        fixture.transfer(bob.id, committee, Asset::new(bu, usd)).unwrap();
        fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        *blocks_generated += 1;
        fixture.enable_fees().unwrap();
        fixture.change_fees(&new_fees, None).unwrap();
        fixture.set_expiration();
        fixture.transfer(committee, alice.id, Asset::new(ac, core)).unwrap();
        fixture.transfer(committee, alice.id, Asset::new(au, usd)).unwrap();
        fixture.transfer(committee, bob.id, Asset::new(bc, core)).unwrap();
        fixture.transfer(committee, bob.id, Asset::new(bu, usd)).unwrap();
    };

    for i in 0..4 {
        let expire_order = i % 2 != 0;
        let before_hardfork_445 = i < 2;
        if i == 2 {
            fixture.generate_blocks_until(chain_core::hardfork::hardfork_445_time(), true, skip).unwrap();
            fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        }
        fixture.enable_fees().unwrap();
        fixture.change_fees(&new_fees, None).unwrap();
        fixture.set_expiration();
        let mut blocks_generated = 0;
        let mut exp = fixture.db.head_block_time();
        let (core_fee_refund_core, core_fee_refund_usd, usd_fee_refund_core, usd_fee_refund_usd) =
            if fixture.db.head_block_time() > chain_core::hardfork::hardfork_445_time() {
                (order_create_fee, 0, order_create_fee, 0)
            } else {
                (0, 0, 0, 0)
            };
        let mut alice_bc = alice_b0;
        let mut alice_bu = alice_b0;
        let mut bob_bc = bob_b0;
        let mut bob_bu = bob_b0;
        let mut pool_b = pool_0;
        let mut accum_b = 0;
        let phase = |step: &str| format!("i={i} {step}");

        let ao1 = LimitOrderId::from_object_id(create_sell_order(
            &mut fixture, alice.id, Asset::new(1000, core), Asset::new(1000, usd), maximum_time(), Price::unit_price(core),
        ).unwrap()).unwrap();
        let bo1 = LimitOrderId::from_object_id(create_sell_order(
            &mut fixture, bob.id, Asset::new(500, usd), Asset::new(1000, core), exp, cer,
        ).unwrap()).unwrap();
        alice_bc -= order_create_fee + 1000;
        bob_bu -= order_create_fee + 500;
        pool_b -= order_create_fee;
        accum_b += order_create_fee;
        fee_check(&fixture, &phase("ao1/bo1"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        if !expire_order {
            let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(bo1.to_object_id()).unwrap().clone();
            fixture.cancel_limit_order(&obj).unwrap();
        } else {
            drain_and_restore(&mut fixture, alice_bc, alice_bu, bob_bc, bob_bu, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if !expire_order || !before_hardfork_445 {
            bob_bc -= order_cancel_fee;
        }
        bob_bc += usd_fee_refund_core;
        bob_bu += 500 + usd_fee_refund_usd;
        fee_check(&fixture, &phase("bo1 cancel/expire"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(ao1.to_object_id()).unwrap().clone();
        fixture.cancel_limit_order(&obj).unwrap();
        alice_bc -= order_cancel_fee;
        alice_bc += 1000 + core_fee_refund_core;
        alice_bu += core_fee_refund_usd;
        fee_check(&fixture, &phase("ao1 cancel"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        let ao2 = LimitOrderId::from_object_id(create_sell_order(
            &mut fixture, alice.id, Asset::new(1000, core), Asset::new(200, usd), exp, cer,
        ).unwrap()).unwrap();
        assert!(create_sell_order(&mut fixture, bob.id, Asset::new(100, usd), Asset::new(500, core), maximum_time(), Price::unit_price(core)).is_none());
        alice_bc -= 1000;
        alice_bu -= order_create_fee;
        pool_b -= order_create_fee;
        accum_b += order_create_fee;
        bob_bc -= order_create_fee;
        bob_bu -= 100;
        alice_bu += 100;
        bob_bc += 500;
        fee_check(&fixture, &phase("ao2/bo2"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        if !expire_order {
            let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(ao2.to_object_id()).unwrap().clone();
            fixture.cancel_limit_order(&obj).unwrap();
        } else {
            drain_and_restore(&mut fixture, alice_bc, alice_bu, bob_bc, bob_bu, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if !expire_order {
            alice_bc -= order_cancel_fee;
        }
        alice_bc += 500;
        fee_check(&fixture, &phase("ao2 cancel/expire"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        let mk_ao3 = |fixture: &mut DatabaseFixture, min_receive: i64| {
            LimitOrderId::from_object_id(create_sell_order(
                fixture, alice.id, Asset::new(1000, core), Asset::new(min_receive, usd),
                maximum_time(), cer,
            ).unwrap()).unwrap()
        };
        let ao31 = mk_ao3(&mut fixture, 200);
        let ao32 = mk_ao3(&mut fixture, 2000);
        let ao33 = mk_ao3(&mut fixture, 200);
        let ao34 = mk_ao3(&mut fixture, 200);
        let ao35 = mk_ao3(&mut fixture, 200);
        alice_bc -= 1000 * 5;
        alice_bu -= order_create_fee * 5;
        pool_b -= order_create_fee * 5;
        accum_b += order_create_fee * 5;
        fee_check(&fixture, &phase("ao31..35"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        assert!(create_sell_order(&mut fixture, bob.id, Asset::new(500, usd), Asset::new(2500, core), exp, Price::unit_price(core)).is_none());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao31.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao32.to_object_id()).is_ok());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao33.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao34.to_object_id()).is_ok());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao35.to_object_id()).is_ok());
        bob_bc -= order_create_fee;
        bob_bu -= 500;
        alice_bu += 500;
        bob_bc += 2500;
        fee_check(&fixture, &phase("bo31"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        let bo32 = LimitOrderId::from_object_id(create_sell_order(
            &mut fixture, bob.id, Asset::new(500, usd), Asset::new(2500, core), exp, Price::unit_price(core),
        ).unwrap()).unwrap();
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao31.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao32.to_object_id()).is_ok());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao33.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao34.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao35.to_object_id()).is_err());
        bob_bc -= order_create_fee;
        bob_bu -= 500;
        alice_bu += 300;
        bob_bc += 1500;
        fee_check(&fixture, &phase("bo32"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        if !expire_order {
            let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(bo32.to_object_id()).unwrap().clone();
            fixture.cancel_limit_order(&obj).unwrap();
        } else {
            drain_and_restore(&mut fixture, alice_bc, alice_bu, bob_bc, bob_bu, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if !expire_order {
            bob_bc -= order_cancel_fee;
        }
        bob_bu += 200;
        fee_check(&fixture, &phase("bo32 cancel/expire"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(ao32.to_object_id()).unwrap().clone();
        fixture.cancel_limit_order(&obj).unwrap();
        alice_bc -= order_cancel_fee;
        alice_bc += 1000 + usd_fee_refund_core;
        alice_bu += usd_fee_refund_usd;
        fee_check(&fixture, &phase("ao32 cancel"), alice_bc, alice_bu, bob_bc, bob_bu, pool_b, accum_b);

        fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        blocks_generated += 1;
        while blocks_generated > 0 {
            fixture.pop_block().unwrap();
            blocks_generated -= 1;
        }
    }
}

/// `fee_tests/bsip26_fee_refund_test`: BSIP 26 deferred fee refunds and
/// cancellation fees across hardforks 445, core-604 and core-1604, with
/// manual cancellation and expiration, low and high cancellation fees.
#[test]
fn bsip26_fee_refund_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::market::{
        LimitOrderCancelFeeParams, LimitOrderCreateFeeParams, LimitOrderUpdateFeeParams,
    };
    use protocol::ops::transfer::TransferFeeParams;
    use protocol::types::ids::LimitOrderId;

    use crate::helpers::{create_sell_order, create_uia, fund_fee_pool};

    let mut fixture = DatabaseFixture::for_test("bsip26_fee_refund_test", "fee_tests");
    fixture.set_expiration();
    actors!(fixture, alice, bob, izzy);
    let core = AssetId::default();
    let alice_b0: i64 = 1_000_000;
    let bob_b0: i64 = 1_000_000;
    let pool_0: i64 = 1_000_000;
    fixture.transfer(AccountId::default(), alice.id, Asset::new(alice_b0, core)).unwrap();
    fixture.transfer(AccountId::default(), bob.id, Asset::new(bob_b0, core)).unwrap();
    let cer_core_amount: i64 = 1801;
    let cer_usd_amount: i64 = 3;
    let tmp_cer = Price::new(Asset::new(cer_core_amount, core), Asset::new(cer_usd_amount, AssetId::new(1).unwrap()));
    let usd = fixture.create_user_issued_asset_with(
        "IZZYUSD", izzy.id, 1, tmp_cer, 2, 0, Default::default(),
    ).unwrap();
    fixture.issue_uia(alice.id, Asset::new(alice_b0, usd)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(bob_b0, usd)).unwrap();
    fund_fee_pool(&mut fixture, AccountId::default(), usd, pool_0);
    let order_create_fee: i64 = 547;
    let order_update_fee: i64 = 487;
    let order_cancel_fee1: i64 = 139;
    let order_cancel_fee2: i64 = 829;
    let skip = chain_core::database::Database::SKIP_WITNESS_SIGNATURE
        | chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES
        | chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK
        | chain_core::database::Database::SKIP_BLOCK_SIZE_CHECK
        | chain_core::database::Database::SKIP_TAPOS_CHECK
        | chain_core::database::Database::SKIP_MERKLE_CHECK;
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    let common_fees = vec![
        FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: order_create_fee as u64 }),
        FeeParameters::LimitOrderUpdate(LimitOrderUpdateFeeParams { fee: order_update_fee as u64 }),
        FeeParameters::Transfer(TransferFeeParams { fee: 0, price_per_kbyte: 0, ..Default::default() }),
    ];
    let mut new_fees = common_fees.clone();
    new_fees.push(FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: order_cancel_fee1 as u64 }));
    let mut new_fees2 = common_fees.clone();
    new_fees2.push(FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: order_cancel_fee2 as u64 }));
    let committee = AccountId::default();

    for i in 0..16 {
        let expire_order = i % 2 != 0;
        let high_cancel_fee = i % 4 >= 2;
        let before_hardfork_445 = i < 4;
        let after_bsip26 = i >= 8;
        let after_core_hf1604 = i >= 12;
        if i == 4 {
            fixture.generate_blocks_until(chain_core::hardfork::hardfork_445_time(), true, skip).unwrap();
            fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        } else if i == 8 {
            fixture.generate_blocks_until(chain_core::hardfork::hardfork_core_604_time(), true, skip).unwrap();
            fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        } else if i == 12 {
            fixture.generate_blocks_until(chain_core::hardfork::hardfork_core_1604_time(), true, skip).unwrap();
            fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        }
        let order_cancel_fee = if high_cancel_fee { order_cancel_fee2 } else { order_cancel_fee1 };
        let new_fees = if high_cancel_fee { &new_fees2 } else { &new_fees };
        let usd_create_fee = (order_create_fee * cer_usd_amount) / cer_core_amount
            + i64::from((order_create_fee * cer_usd_amount) % cer_core_amount != 0);
        let usd_update_fee = (order_update_fee * cer_usd_amount) / cer_core_amount
            + i64::from((order_update_fee * cer_usd_amount) % cer_core_amount != 0);
        let usd_cancel_fee = (order_cancel_fee * cer_usd_amount) / cer_core_amount
            + i64::from((order_cancel_fee * cer_usd_amount) % cer_core_amount != 0);
        let core_create_fee = usd_create_fee * cer_core_amount / cer_usd_amount;
        let core_update_fee = usd_update_fee * cer_core_amount / cer_usd_amount;
        let core_cancel_fee = usd_cancel_fee * cer_core_amount / cer_usd_amount;
        assert!(core_cancel_fee >= order_cancel_fee);
        fixture.enable_fees().unwrap();
        fixture.change_fees(new_fees, None).unwrap();
        fixture.set_expiration();
        let mut blocks_generated = 0;
        let mut exp = fixture.db.head_block_time();
        let cer = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().options.core_exchange_rate;
        let (core_fee_refund_core, core_fee_refund_usd, usd_fee_refund_core, usd_fee_refund_usd,
             accum_on_new, accum_on_fill, pool_refund) =
            if fixture.db.head_block_time() > chain_core::hardfork::hardfork_core_604_time() {
                (order_create_fee, 0, 0, usd_create_fee, 0, usd_create_fee, core_create_fee)
            } else if fixture.db.head_block_time() > chain_core::hardfork::hardfork_445_time() {
                (order_create_fee, 0, core_create_fee, 0, usd_create_fee, 0, 0)
            } else {
                (0, 0, 0, 0, usd_create_fee, 0, 0)
            };
        let usd_update_fee_refund_usd = usd_update_fee;
        let update_net_fee = order_cancel_fee * order_update_fee / order_create_fee;
        let alice_bc = std::cell::Cell::new(alice_b0);
        let alice_bu = std::cell::Cell::new(alice_b0);
        let bob_bc = std::cell::Cell::new(bob_b0);
        let bob_bu = std::cell::Cell::new(bob_b0);
        let pool_b = std::cell::Cell::new(pool_0);
        let accum_b = std::cell::Cell::new(0);
        let check = |fixture: &DatabaseFixture, phase: &str| {
            assert_eq!(fixture.db.get_balance(alice.id, core).unwrap().amount.get(), alice_bc.get(), "{phase}: alice core");
            assert_eq!(fixture.db.get_balance(alice.id, usd).unwrap().amount.get(), alice_bu.get(), "{phase}: alice usd");
            assert_eq!(fixture.db.get_balance(bob.id, core).unwrap().amount.get(), bob_bc.get(), "{phase}: bob core");
            assert_eq!(fixture.db.get_balance(bob.id, usd).unwrap().amount.get(), bob_bu.get(), "{phase}: bob usd");
            let dyn_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id();
            let dyn_data = fixture.db.get::<chain_core::asset::AssetDynamicDataObject>(dyn_id).unwrap();
            assert_eq!(dyn_data.fee_pool, pool_b.get(), "{phase}: fee pool");
            assert_eq!(dyn_data.accumulated_fees, accum_b.get(), "{phase}: accumulated");
        };
        let phase = |step: &str| format!("i={i} {step}");
        let drain_and_restore = |fixture: &mut DatabaseFixture, blocks_generated: &mut u32| {
            fixture.transfer(alice.id, committee, Asset::new(alice_bc.get(), core)).unwrap();
            fixture.transfer(alice.id, committee, Asset::new(alice_bu.get(), usd)).unwrap();
            fixture.transfer(bob.id, committee, Asset::new(bob_bc.get(), core)).unwrap();
            fixture.transfer(bob.id, committee, Asset::new(bob_bu.get(), usd)).unwrap();
            fixture.generate_block_with(skip, &keys::null_private_key(), 0);
            *blocks_generated += 1;
            fixture.enable_fees().unwrap();
            fixture.change_fees(new_fees, None).unwrap();
            fixture.set_expiration();
            fixture.transfer(committee, alice.id, Asset::new(alice_bc.get(), core)).unwrap();
            fixture.transfer(committee, alice.id, Asset::new(alice_bu.get(), usd)).unwrap();
            fixture.transfer(committee, bob.id, Asset::new(bob_bc.get(), core)).unwrap();
            fixture.transfer(committee, bob.id, Asset::new(bob_bu.get(), usd)).unwrap();
        };
        let cancel = |fixture: &mut DatabaseFixture, id: LimitOrderId| {
            let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(id.to_object_id()).unwrap().clone();
            fixture.cancel_limit_order(&obj).unwrap();
        };
        let order = |fixture: &mut DatabaseFixture, who: AccountId,
                     amount: Asset, recv: Asset, exp: chain_core::helpers::TimePointSec,
                     fee_cer: Price| -> LimitOrderId {
            LimitOrderId::from_object_id(create_sell_order(fixture, who, amount, recv, exp, fee_cer).unwrap()).unwrap()
        };

        let ao1 = order(&mut fixture, alice.id, Asset::new(1000, core), Asset::new(1000, usd), exp, Price::unit_price(core));
        alice_bc.set(alice_bc.get() - (order_create_fee + 1000));
        check(&fixture, &phase("ao1"));
        if after_core_hf1604 {
            fixture.update_limit_order_with_cer(ao1, None, Some(Asset::new(100, core)), None, &cer).unwrap();
            alice_bc.set(alice_bc.get() - 100 - std::cmp::min(order_create_fee, update_net_fee) + order_create_fee);
            alice_bu.set(alice_bu.get() - usd_update_fee);
            pool_b.set(pool_b.get() - core_update_fee);
        }
        check(&fixture, &phase("ao1 updated"));
        if !expire_order {
            cancel(&mut fixture, ao1);
        } else {
            drain_and_restore(&mut fixture, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if after_core_hf1604 {
            if !expire_order {
                alice_bc.set(alice_bc.get() - order_cancel_fee);
            } else {
                let capped_core_cancel_fee = std::cmp::min(order_cancel_fee, core_update_fee);
                pool_b.set(pool_b.get() - capped_core_cancel_fee);
                let capped_usd_cancel_fee = (capped_core_cancel_fee * usd_update_fee) / core_update_fee
                    + i64::from((capped_core_cancel_fee * usd_update_fee) % core_update_fee != 0);
                let capped_usd_cancel_fee = std::cmp::min(capped_usd_cancel_fee, usd_update_fee);
                alice_bu.set(alice_bu.get() - capped_usd_cancel_fee);
                accum_b.set(accum_b.get() + capped_usd_cancel_fee);
            }
            alice_bc.set(alice_bc.get() + 100);
            alice_bu.set(alice_bu.get() + usd_update_fee_refund_usd);
            pool_b.set(pool_b.get() + core_update_fee);
        } else {
            if !expire_order {
                alice_bc.set(alice_bc.get() - order_cancel_fee);
            } else if before_hardfork_445 {
                // no fee on expired order before hardfork 445
            } else {
                alice_bc.set(alice_bc.get() - std::cmp::min(order_cancel_fee, order_create_fee));
            }
            alice_bc.set(alice_bc.get() + core_fee_refund_core);
            alice_bu.set(alice_bu.get() + core_fee_refund_usd);
        }
        alice_bc.set(alice_bc.get() + 1000);
        check(&fixture, &phase("ao1 done"));

        let bo1 = order(&mut fixture, bob.id, Asset::new(500, usd), Asset::new(1000, core), exp, cer);
        bob_bu.set(bob_bu.get() - (usd_create_fee + 500));
        pool_b.set(pool_b.get() - core_create_fee);
        accum_b.set(accum_b.get() + accum_on_new);
        check(&fixture, &phase("bo1"));
        if after_core_hf1604 {
            fixture.update_limit_order_with_cer(bo1, None, Some(Asset::new(100, usd)), None, &Price::unit_price(core)).unwrap();
            bob_bu.set(bob_bu.get() - 100 + usd_create_fee);
            bob_bc.set(bob_bc.get() - order_update_fee);
            let capped_core_cancel_fee = std::cmp::min(update_net_fee, core_create_fee);
            let capped_usd_cancel_fee = (capped_core_cancel_fee * usd_create_fee) / core_create_fee
                + i64::from((capped_core_cancel_fee * usd_create_fee) % core_create_fee != 0);
            let capped_usd_cancel_fee = std::cmp::min(capped_usd_cancel_fee, usd_create_fee);
            bob_bu.set(bob_bu.get() - capped_usd_cancel_fee);
            pool_b.set(pool_b.get() + core_create_fee - capped_core_cancel_fee);
            accum_b.set(accum_b.get() + capped_usd_cancel_fee);
            check(&fixture, &phase("bo1 updated"));
        }
        if !expire_order {
            cancel(&mut fixture, bo1);
        } else {
            drain_and_restore(&mut fixture, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if after_core_hf1604 {
            bob_bc.set(bob_bc.get() - if !expire_order { order_cancel_fee } else { std::cmp::min(order_cancel_fee, order_update_fee) });
            bob_bc.set(bob_bc.get() + order_update_fee);
            bob_bu.set(bob_bu.get() + 100);
        } else {
            if !expire_order {
                bob_bc.set(bob_bc.get() - order_cancel_fee);
            } else if before_hardfork_445 {
                // no fee
            } else if !after_bsip26 {
                bob_bc.set(bob_bc.get() - std::cmp::min(order_cancel_fee, core_create_fee));
            } else {
                let capped_core_cancel_fee = std::cmp::min(order_cancel_fee, core_create_fee);
                let capped_usd_cancel_fee = (capped_core_cancel_fee * usd_create_fee) / core_create_fee
                    + i64::from((capped_core_cancel_fee * usd_create_fee) % core_create_fee != 0);
                let capped_usd_cancel_fee = std::cmp::min(capped_usd_cancel_fee, usd_create_fee);
                pool_b.set(pool_b.get() - capped_core_cancel_fee);
                bob_bu.set(bob_bu.get() - capped_usd_cancel_fee);
                accum_b.set(accum_b.get() + capped_usd_cancel_fee);
            }
            bob_bc.set(bob_bc.get() + usd_fee_refund_core);
            bob_bu.set(bob_bu.get() + usd_fee_refund_usd);
            pool_b.set(pool_b.get() + pool_refund);
        }
        bob_bu.set(bob_bu.get() + 500);
        check(&fixture, &phase("bo1 done"));

        let ao2 = order(&mut fixture, alice.id, Asset::new(1000, core), Asset::new(200, usd), exp, cer);
        alice_bc.set(alice_bc.get() - 1000);
        alice_bu.set(alice_bu.get() - usd_create_fee);
        pool_b.set(pool_b.get() - core_create_fee);
        accum_b.set(accum_b.get() + accum_on_new);
        if after_core_hf1604 {
            fixture.update_limit_order_with_cer(ao2, None, Some(Asset::new(100, core)), None, &cer).unwrap();
            alice_bc.set(alice_bc.get() - 100);
            alice_bu.set(alice_bu.get() - usd_update_fee + usd_create_fee);
            pool_b.set(pool_b.get() - core_update_fee + core_create_fee);
            let capped_core_cancel_fee = std::cmp::min(update_net_fee, core_create_fee);
            let capped_usd_cancel_fee = (capped_core_cancel_fee * usd_create_fee) / core_create_fee
                + i64::from((capped_core_cancel_fee * usd_create_fee) % core_create_fee != 0);
            let capped_usd_cancel_fee = std::cmp::min(capped_usd_cancel_fee, usd_create_fee);
            pool_b.set(pool_b.get() - capped_core_cancel_fee);
            alice_bu.set(alice_bu.get() - capped_usd_cancel_fee);
            accum_b.set(accum_b.get() + capped_usd_cancel_fee);
            check(&fixture, &phase("ao2 updated"));
            fixture.update_limit_order_with_cer(ao2, None, Some(Asset::new(100, core)), None, &cer).unwrap();
            alice_bc.set(alice_bc.get() - 100);
            pool_b.set(pool_b.get() - core_update_fee + core_update_fee);
            let capped_core_cancel_fee = std::cmp::min(update_net_fee, core_update_fee);
            let capped_usd_cancel_fee = (capped_core_cancel_fee * usd_update_fee) / core_update_fee
                + i64::from((capped_core_cancel_fee * usd_update_fee) % core_update_fee != 0);
            let capped_usd_cancel_fee = std::cmp::min(capped_usd_cancel_fee, usd_update_fee);
            pool_b.set(pool_b.get() - capped_core_cancel_fee);
            alice_bu.set(alice_bu.get() - usd_update_fee + usd_update_fee - capped_usd_cancel_fee);
            accum_b.set(accum_b.get() + capped_usd_cancel_fee);
            check(&fixture, &phase("ao2 updated again"));
        }
        assert!(create_sell_order(&mut fixture, bob.id, Asset::new(100, usd), Asset::new(500, core), maximum_time(), Price::unit_price(core)).is_none());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao2.to_object_id()).is_ok());
        bob_bc.set(bob_bc.get() - order_create_fee + 500);
        bob_bu.set(bob_bu.get() - 100);
        alice_bu.set(alice_bu.get() + 100);
        accum_b.set(accum_b.get() + if after_core_hf1604 { usd_update_fee } else { accum_on_fill });
        check(&fixture, &phase("bo2 fill"));
        if !expire_order {
            cancel(&mut fixture, ao2);
        } else {
            drain_and_restore(&mut fixture, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if !expire_order {
            alice_bc.set(alice_bc.get() - order_cancel_fee);
        }
        alice_bc.set(alice_bc.get() + 500 + if after_core_hf1604 { 200 } else { 0 });
        check(&fixture, &phase("ao2 done"));

        let mk_ao3 = |fixture: &mut DatabaseFixture, min_receive: i64| {
            LimitOrderId::from_object_id(create_sell_order(
                fixture, alice.id, Asset::new(1000, core), Asset::new(min_receive, usd),
                maximum_time(), cer,
            ).unwrap()).unwrap()
        };
        let ao31 = mk_ao3(&mut fixture, 200);
        let ao32 = mk_ao3(&mut fixture, 2000);
        let ao33 = mk_ao3(&mut fixture, 200);
        let ao34 = mk_ao3(&mut fixture, 200);
        let ao35 = mk_ao3(&mut fixture, 200);
        alice_bc.set(alice_bc.get() - 1000 * 5);
        alice_bu.set(alice_bu.get() - usd_create_fee * 5);
        pool_b.set(pool_b.get() - core_create_fee * 5);
        accum_b.set(accum_b.get() + accum_on_new * 5);
        check(&fixture, &phase("ao31..35"));

        assert!(create_sell_order(&mut fixture, bob.id, Asset::new(500, usd), Asset::new(2500, core), exp, Price::unit_price(core)).is_none());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao31.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao32.to_object_id()).is_ok());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao33.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao34.to_object_id()).is_ok());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao35.to_object_id()).is_ok());
        bob_bc.set(bob_bc.get() - order_create_fee + 2500);
        bob_bu.set(bob_bu.get() - 500);
        alice_bu.set(alice_bu.get() + 500);
        accum_b.set(accum_b.get() + accum_on_fill * 3);
        check(&fixture, &phase("bo31"));

        let bo32 = order(&mut fixture, bob.id, Asset::new(500, usd), Asset::new(2500, core), exp, Price::unit_price(core));
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao31.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao32.to_object_id()).is_ok());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao33.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao34.to_object_id()).is_err());
        assert!(fixture.db.get::<chain_core::market::LimitOrderObject>(ao35.to_object_id()).is_err());
        bob_bc.set(bob_bc.get() - order_create_fee + 1500);
        bob_bu.set(bob_bu.get() - 500);
        alice_bu.set(alice_bu.get() + 300);
        accum_b.set(accum_b.get() + accum_on_fill);
        check(&fixture, &phase("bo32"));

        if !expire_order {
            cancel(&mut fixture, bo32);
        } else {
            drain_and_restore(&mut fixture, &mut blocks_generated);
            exp = fixture.db.head_block_time();
        }
        if !expire_order {
            bob_bc.set(bob_bc.get() - order_cancel_fee);
        }
        bob_bu.set(bob_bu.get() + 200);
        check(&fixture, &phase("bo32 done"));

        cancel(&mut fixture, ao32);
        alice_bc.set(alice_bc.get() - order_cancel_fee + 1000 + usd_fee_refund_core);
        alice_bu.set(alice_bu.get() + usd_fee_refund_usd);
        pool_b.set(pool_b.get() + pool_refund);
        check(&fixture, &phase("ao32 cancel"));

        fixture.generate_block_with(skip, &keys::null_private_key(), 0);
        blocks_generated += 1;
        while blocks_generated > 0 {
            fixture.pop_block().unwrap();
            blocks_generated -= 1;
        }
    }
}

/// `fee_tests/bsip26_fee_refund_cross_test`: orders created before hardforks
/// 445 / core-604 and cancelled or expired after them, covering deferred
/// non-core fee refunds across the fork boundaries.
#[test]
fn bsip26_fee_refund_cross_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::market::{LimitOrderCancelFeeParams, LimitOrderCreateFeeParams};
    use protocol::ops::transfer::TransferFeeParams;
    use protocol::types::ids::LimitOrderId;

    use crate::helpers::{create_sell_order, create_uia, fund_fee_pool};

    let mut fixture = DatabaseFixture::for_test("bsip26_fee_refund_cross_test", "fee_tests");
    actors!(fixture, alice, bob, izzy);
    let core = AssetId::default();
    let alice_b0: i64 = 1_000_000;
    let bob_b0: i64 = 1_000_000;
    let pool_0: i64 = 1_000_000;
    fixture.transfer(AccountId::default(), alice.id, Asset::new(alice_b0, core)).unwrap();
    fixture.transfer(AccountId::default(), bob.id, Asset::new(bob_b0, core)).unwrap();
    let cer_core_amount: i64 = 1801;
    let cer_usd_amount: i64 = 3;
    let tmp_cer = Price::new(Asset::new(cer_core_amount, core), Asset::new(cer_usd_amount, AssetId::new(1).unwrap()));
    let usd = fixture.create_user_issued_asset_with(
        "IZZYUSD", izzy.id, 1, tmp_cer, 2, 0, Default::default(),
    ).unwrap();
    fixture.issue_uia(alice.id, Asset::new(alice_b0, usd)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(bob_b0, usd)).unwrap();
    fund_fee_pool(&mut fixture, AccountId::default(), usd, pool_0);
    let order_create_fee: i64 = 547;
    let order_cancel_fee: i64 = 139;
    let usd_create_fee = (order_create_fee * cer_usd_amount) / cer_core_amount
        + i64::from((order_create_fee * cer_usd_amount) % cer_core_amount != 0);
    let usd_cancel_fee = (order_cancel_fee * cer_usd_amount) / cer_core_amount
        + i64::from((order_cancel_fee * cer_usd_amount) % cer_core_amount != 0);
    let core_create_fee = usd_create_fee * cer_core_amount / cer_usd_amount;
    let core_cancel_fee = usd_cancel_fee * cer_core_amount / cer_usd_amount;
    assert!(core_cancel_fee >= order_cancel_fee);
    let skip = chain_core::database::Database::SKIP_WITNESS_SIGNATURE
        | chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES
        | chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK
        | chain_core::database::Database::SKIP_BLOCK_SIZE_CHECK
        | chain_core::database::Database::SKIP_TAPOS_CHECK
        | chain_core::database::Database::SKIP_MERKLE_CHECK;
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    let new_fees = [
        FeeParameters::LimitOrderCreate(LimitOrderCreateFeeParams { fee: order_create_fee as u64 }),
        FeeParameters::LimitOrderCancel(LimitOrderCancelFeeParams { fee: order_cancel_fee as u64 }),
        FeeParameters::Transfer(TransferFeeParams { fee: 0, price_per_kbyte: 0, ..Default::default() }),
    ];
    fixture.enable_fees().unwrap();
    fixture.change_fees(&new_fees, None).unwrap();
    fixture.set_expiration();
    let params = fixture.db.get_global_properties().parameters.clone();
    let gap = u32::from(params.block_interval) * (u32::from(params.maintenance_skip_slots) + 1);
    let hf604 = chain_core::hardfork::hardfork_core_604_time();
    let exp = chain_core::helpers::TimePointSec::new(hf604.sec_since_epoch() + gap * 3);
    let exp1 = chain_core::helpers::TimePointSec::new(hf604.sec_since_epoch() + gap * 13);
    let exp2 = chain_core::helpers::TimePointSec::new(hf604.sec_since_epoch() + gap * 23);
    let cer = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().options.core_exchange_rate;
    let alice_bc = std::cell::Cell::new(alice_b0);
    let alice_bu = std::cell::Cell::new(alice_b0);
    let bob_bc = std::cell::Cell::new(bob_b0);
    let bob_bu = std::cell::Cell::new(bob_b0);
    let pool_b = std::cell::Cell::new(pool_0);
    let accum_b = std::cell::Cell::new(0);
    let check = |fixture: &DatabaseFixture, phase: &str| {
        assert_eq!(fixture.db.get_balance(alice.id, core).unwrap().amount.get(), alice_bc.get(), "{phase}: alice core");
        assert_eq!(fixture.db.get_balance(alice.id, usd).unwrap().amount.get(), alice_bu.get(), "{phase}: alice usd");
        assert_eq!(fixture.db.get_balance(bob.id, core).unwrap().amount.get(), bob_bc.get(), "{phase}: bob core");
        assert_eq!(fixture.db.get_balance(bob.id, usd).unwrap().amount.get(), bob_bu.get(), "{phase}: bob usd");
        let dyn_id = fixture.db.get::<AssetObject>(usd.to_object_id()).unwrap().dynamic_asset_data_id.to_object_id();
        let dyn_data = fixture.db.get::<chain_core::asset::AssetDynamicDataObject>(dyn_id).unwrap();
        assert_eq!(dyn_data.fee_pool, pool_b.get(), "{phase}: fee pool");
        assert_eq!(dyn_data.accumulated_fees, accum_b.get(), "{phase}: accumulated");
    };
    let refresh = |fixture: &mut DatabaseFixture| {
        fixture.enable_fees().unwrap();
        fixture.change_fees(&new_fees, None).unwrap();
        fixture.set_expiration();
    };
    let order = |fixture: &mut DatabaseFixture, who: AccountId,
                 amount: Asset, recv: Asset, exp: chain_core::helpers::TimePointSec,
                 fee_cer: Price| -> LimitOrderId {
        LimitOrderId::from_object_id(create_sell_order(fixture, who, amount, recv, exp, fee_cer).unwrap()).unwrap()
    };
    let fill = |fixture: &mut DatabaseFixture, who: AccountId,
                amount: Asset, recv: Asset| {
        assert!(create_sell_order(fixture, who, amount, recv, maximum_time(), Price::unit_price(core)).is_none());
    };
    let cancel = |fixture: &mut DatabaseFixture, id: LimitOrderId| {
        let obj = fixture.db.get::<chain_core::market::LimitOrderObject>(id.to_object_id()).unwrap().clone();
        fixture.cancel_limit_order(&obj).unwrap();
    };
    let create_core_order = |fixture: &mut DatabaseFixture, sell: i64, receive_usd: i64,
                             exp: chain_core::helpers::TimePointSec| {
        order(fixture, alice.id, Asset::new(sell, core), Asset::new(receive_usd, usd), exp, Price::unit_price(core))
    };
    let create_usd_order = |fixture: &mut DatabaseFixture, sell_usd: i64, receive: i64,
                            exp: chain_core::helpers::TimePointSec| {
        order(fixture, bob.id, Asset::new(sell_usd, usd), Asset::new(receive, core), exp, cer)
    };

    let ao1 = create_core_order(&mut fixture, 1000, 100_000, maximum_time());
    let ao2 = create_core_order(&mut fixture, 800, 100_000, exp);
    let bo1 = create_usd_order(&mut fixture, 1000, 100_000, maximum_time());
    let bo2 = create_usd_order(&mut fixture, 800, 100_000, exp);
    alice_bc.set(alice_bc.get() - (order_create_fee * 2 + 1000 + 800));
    bob_bu.set(bob_bu.get() - (usd_create_fee * 2 + 1000 + 800));
    pool_b.set(pool_b.get() - core_create_fee * 2);
    accum_b.set(accum_b.get() + usd_create_fee * 2);
    let mut ao1_remain = 1000;
    let mut ao2_remain = 800;
    let mut bo1_remain = 1000;
    let mut bo2_remain = 800;
    check(&fixture, "ao1..bo2");

    let ao3 = create_core_order(&mut fixture, 900, 27_000, maximum_time());
    fill(&mut fixture, bob.id, Asset::new(6000, usd), Asset::new(200, core));
    alice_bc.set(alice_bc.get() - (order_create_fee + 900));
    alice_bu.set(alice_bu.get() + 6000);
    bob_bc.set(bob_bc.get() - order_create_fee + 200);
    bob_bu.set(bob_bu.get() - 6000);
    let mut ao3_remain = 900 - 200;
    check(&fixture, "ao3");

    let ao4 = create_core_order(&mut fixture, 700, 14_000, exp);
    fill(&mut fixture, bob.id, Asset::new(2000, usd), Asset::new(100, core));
    alice_bc.set(alice_bc.get() - (order_create_fee + 700));
    alice_bu.set(alice_bu.get() + 2000);
    bob_bc.set(bob_bc.get() - order_create_fee + 100);
    bob_bu.set(bob_bu.get() - 2000);
    let mut ao4_remain = 700 - 100;
    check(&fixture, "ao4");

    let bo3 = create_usd_order(&mut fixture, 500, 15_000, maximum_time());
    fill(&mut fixture, alice.id, Asset::new(4500, core), Asset::new(150, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 4500));
    alice_bu.set(alice_bu.get() + 150);
    bob_bc.set(bob_bc.get() + 4500);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 500));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo3_remain = 500 - 150;
    check(&fixture, "bo3");

    let bo4 = create_usd_order(&mut fixture, 300, 6000, exp);
    fill(&mut fixture, alice.id, Asset::new(1400, core), Asset::new(70, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 1400));
    alice_bu.set(alice_bu.get() + 70);
    bob_bc.set(bob_bc.get() + 1400);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 300));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo4_remain = 300 - 70;
    check(&fixture, "bo4");

    let ao11 = create_core_order(&mut fixture, 510, 9180, maximum_time());
    alice_bc.set(alice_bc.get() - (order_create_fee + 510));
    let mut ao11_remain = 510;
    check(&fixture, "ao11");

    let ao12 = create_core_order(&mut fixture, 256, 4096, exp2);
    alice_bc.set(alice_bc.get() - (order_create_fee + 256));
    let mut ao12_remain = 256;
    check(&fixture, "ao12");

    let bo11 = create_usd_order(&mut fixture, 388, 6984, maximum_time());
    bob_bu.set(bob_bu.get() - (usd_create_fee + 388));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo11_remain = 388;
    check(&fixture, "bo11");

    let bo12 = create_usd_order(&mut fixture, 213, 3621, exp2);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 213));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo12_remain = 213;
    check(&fixture, "bo12");

    let ao5 = create_core_order(&mut fixture, 606, 9090, maximum_time());
    alice_bc.set(alice_bc.get() - (order_create_fee + 606));
    let mut ao5_remain = 606;
    check(&fixture, "ao5");

    let bo6 = create_usd_order(&mut fixture, 127, 1270, exp);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 127));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo6_remain = 127;
    check(&fixture, "bo6");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    fixture.generate_blocks_until(chain_core::hardfork::hardfork_445_time(), true, skip).unwrap();
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "hf445");
    refresh(&mut fixture);

    fill(&mut fixture, alice.id, Asset::new(590, core), Asset::new(59, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 590));
    alice_bu.set(alice_bu.get() + 59);
    bob_bc.set(bob_bc.get() + 590);
    bo6_remain -= 59;
    check(&fixture, "fill bo6");

    fill(&mut fixture, bob.id, Asset::new(930, usd), Asset::new(62, core));
    alice_bu.set(alice_bu.get() + 930);
    bob_bc.set(bob_bc.get() - order_create_fee + 62);
    bob_bu.set(bob_bu.get() - 930);
    ao5_remain -= 62;
    check(&fixture, "fill ao5");

    let ao7 = create_core_order(&mut fixture, 1003, 100_000, maximum_time());
    let ao8 = create_core_order(&mut fixture, 803, 100_000, exp1);
    let bo7 = create_usd_order(&mut fixture, 1003, 100_000, maximum_time());
    let bo8 = create_usd_order(&mut fixture, 803, 100_000, exp1);
    alice_bc.set(alice_bc.get() - (order_create_fee * 2 + 1003 + 803));
    bob_bu.set(bob_bu.get() - (usd_create_fee * 2 + 1003 + 803));
    pool_b.set(pool_b.get() - core_create_fee * 2);
    accum_b.set(accum_b.get() + usd_create_fee * 2);
    let mut ao7_remain = 1003;
    let mut ao8_remain = 803;
    let mut bo7_remain = 1003;
    let mut bo8_remain = 803;
    check(&fixture, "ao7..bo8");

    let ao9 = create_core_order(&mut fixture, 909, 2727, maximum_time());
    fill(&mut fixture, bob.id, Asset::new(606, usd), Asset::new(202, core));
    alice_bc.set(alice_bc.get() - (order_create_fee + 909));
    alice_bu.set(alice_bu.get() + 606);
    bob_bc.set(bob_bc.get() - order_create_fee + 202);
    bob_bu.set(bob_bu.get() - 606);
    let mut ao9_remain = 909 - 202;
    check(&fixture, "ao9");

    let ao10 = create_core_order(&mut fixture, 707, 1414, exp);
    fill(&mut fixture, bob.id, Asset::new(202, usd), Asset::new(101, core));
    alice_bc.set(alice_bc.get() - (order_create_fee + 707));
    alice_bu.set(alice_bu.get() + 202);
    bob_bc.set(bob_bc.get() - order_create_fee + 101);
    bob_bu.set(bob_bu.get() - 202);
    let mut ao10_remain = 707 - 101;
    check(&fixture, "ao10");

    let bo9 = create_usd_order(&mut fixture, 505, 1515, maximum_time());
    fill(&mut fixture, alice.id, Asset::new(453, core), Asset::new(151, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 453));
    alice_bu.set(alice_bu.get() + 151);
    bob_bc.set(bob_bc.get() + 453);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 505));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo9_remain = 505 - 151;
    check(&fixture, "bo9");

    let bo10 = create_usd_order(&mut fixture, 302, 604, exp);
    fill(&mut fixture, alice.id, Asset::new(142, core), Asset::new(71, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 142));
    alice_bu.set(alice_bu.get() + 71);
    bob_bc.set(bob_bc.get() + 142);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 302));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo10_remain = 302 - 71;
    check(&fixture, "bo10");

    let ao13 = create_core_order(&mut fixture, 424, 636, maximum_time());
    alice_bc.set(alice_bc.get() - (order_create_fee + 424));
    let mut ao13_remain = 424;
    check(&fixture, "ao13");

    let ao14 = create_core_order(&mut fixture, 525, 630, exp);
    alice_bc.set(alice_bc.get() - (order_create_fee + 525));
    let mut ao14_remain = 525;
    check(&fixture, "ao14");

    let bo13 = create_usd_order(&mut fixture, 364, 546, maximum_time());
    bob_bu.set(bob_bu.get() - (usd_create_fee + 364));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo13_remain = 364;
    check(&fixture, "bo13");

    let bo14 = create_usd_order(&mut fixture, 365, 438, exp);
    bob_bu.set(bob_bu.get() - (usd_create_fee + 365));
    pool_b.set(pool_b.get() - core_create_fee);
    accum_b.set(accum_b.get() + usd_create_fee);
    let mut bo14_remain = 365;
    check(&fixture, "bo14");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    fixture.generate_blocks_until(hf604, true, skip).unwrap();
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "hf604");
    refresh(&mut fixture);

    fill(&mut fixture, bob.id, Asset::new(72, usd), Asset::new(60, core));
    alice_bu.set(alice_bu.get() + 72);
    bob_bc.set(bob_bc.get() - order_create_fee + 60);
    bob_bu.set(bob_bu.get() - 72);
    ao14_remain -= 60;
    check(&fixture, "fill ao14");

    fill(&mut fixture, alice.id, Asset::new(66, core), Asset::new(55, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 66));
    alice_bu.set(alice_bu.get() + 55);
    bob_bc.set(bob_bc.get() + 66);
    bo14_remain -= 55;
    check(&fixture, "fill bo14");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "pre-exp");
    fixture.generate_blocks_until(exp, true, skip).unwrap();
    alice_bc.set(alice_bc.get() + ao2_remain + ao4_remain + ao10_remain + ao14_remain);
    bob_bu.set(bob_bu.get() + bo2_remain + bo4_remain + bo6_remain + bo10_remain + bo14_remain);
    check(&fixture, "expired exp");
    refresh(&mut fixture);

    fill(&mut fixture, bob.id, Asset::new(78, usd), Asset::new(52, core));
    alice_bu.set(alice_bu.get() + 78);
    bob_bc.set(bob_bc.get() - order_create_fee + 52);
    bob_bu.set(bob_bu.get() - 78);
    ao13_remain -= 52;
    check(&fixture, "fill ao13");

    fill(&mut fixture, alice.id, Asset::new(63, core), Asset::new(42, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 63));
    alice_bu.set(alice_bu.get() + 42);
    bob_bc.set(bob_bc.get() + 63);
    bo13_remain -= 42;
    check(&fixture, "fill bo13");

    cancel(&mut fixture, ao1);
    alice_bc.set(alice_bc.get() + ao1_remain - order_cancel_fee);
    check(&fixture, "cancel ao1");
    cancel(&mut fixture, bo1);
    bob_bu.set(bob_bu.get() + bo1_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo1");
    cancel(&mut fixture, ao3);
    alice_bc.set(alice_bc.get() + ao3_remain - order_cancel_fee);
    check(&fixture, "cancel ao3");
    cancel(&mut fixture, bo3);
    bob_bu.set(bob_bu.get() + bo3_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo3");
    cancel(&mut fixture, ao5);
    alice_bc.set(alice_bc.get() + ao5_remain - order_cancel_fee);
    check(&fixture, "cancel ao5");
    cancel(&mut fixture, ao9);
    alice_bc.set(alice_bc.get() + ao9_remain - order_cancel_fee);
    check(&fixture, "cancel ao9");
    cancel(&mut fixture, bo9);
    bob_bu.set(bob_bu.get() + bo9_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo9");
    cancel(&mut fixture, ao13);
    alice_bc.set(alice_bc.get() + ao13_remain - order_cancel_fee);
    check(&fixture, "cancel ao13");
    cancel(&mut fixture, bo13);
    bob_bu.set(bob_bu.get() + bo13_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo13");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "pre-exp1");
    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    fixture.generate_blocks_until(exp1, true, skip).unwrap();
    alice_bc.set(alice_bc.get() + ao8_remain + std::cmp::max(order_create_fee - order_cancel_fee, 0));
    bob_bu.set(bob_bu.get() + bo8_remain);
    bob_bc.set(bob_bc.get() + std::cmp::max(core_create_fee - order_cancel_fee, 0));
    check(&fixture, "expired exp1");
    refresh(&mut fixture);

    cancel(&mut fixture, ao7);
    alice_bc.set(alice_bc.get() + ao7_remain - order_cancel_fee + order_create_fee);
    check(&fixture, "cancel ao7");
    cancel(&mut fixture, bo7);
    bob_bu.set(bob_bu.get() + bo7_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee + core_create_fee);
    check(&fixture, "cancel bo7");

    fill(&mut fixture, bob.id, Asset::new(688, usd), Asset::new(43, core));
    alice_bu.set(alice_bu.get() + 688);
    bob_bc.set(bob_bc.get() - order_create_fee + 43);
    bob_bu.set(bob_bu.get() - 688);
    ao12_remain -= 43;
    check(&fixture, "fill ao12");

    fill(&mut fixture, alice.id, Asset::new(629, core), Asset::new(37, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 629));
    alice_bu.set(alice_bu.get() + 37);
    bob_bc.set(bob_bc.get() + 629);
    bo12_remain -= 37;
    check(&fixture, "fill bo12");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "pre-exp2");
    fixture.generate_blocks_until(exp2, true, skip).unwrap();
    alice_bc.set(alice_bc.get() + ao12_remain);
    bob_bu.set(bob_bu.get() + bo12_remain);
    check(&fixture, "expired exp2");
    refresh(&mut fixture);

    fill(&mut fixture, bob.id, Asset::new(1422, usd), Asset::new(79, core));
    alice_bu.set(alice_bu.get() + 1422);
    bob_bc.set(bob_bc.get() - order_create_fee + 79);
    bob_bu.set(bob_bu.get() - 1422);
    ao11_remain -= 79;
    check(&fixture, "fill ao11");

    fill(&mut fixture, alice.id, Asset::new(1494, core), Asset::new(83, usd));
    alice_bc.set(alice_bc.get() - (order_create_fee + 1494));
    alice_bu.set(alice_bu.get() + 83);
    bob_bc.set(bob_bc.get() + 1494);
    bo11_remain -= 83;
    check(&fixture, "fill bo11");

    cancel(&mut fixture, ao11);
    alice_bc.set(alice_bc.get() + ao11_remain - order_cancel_fee);
    check(&fixture, "cancel ao11");
    cancel(&mut fixture, bo11);
    bob_bu.set(bob_bu.get() + bo11_remain);
    bob_bc.set(bob_bc.get() - order_cancel_fee);
    check(&fixture, "cancel bo11");

    fixture.generate_block_with(skip, &keys::null_private_key(), 0);
    check(&fixture, "final");
}
