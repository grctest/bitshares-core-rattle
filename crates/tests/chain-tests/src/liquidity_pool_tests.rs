//! Port of `tests/tests/liquidity_pool_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( liquidity_pool_tests,
//! database_fixture )`. The C++ fixture helpers `create_liquidity_pool`,
//! `deposit_to_liquidity_pool` and friends are local functions here, built on
//! [`DatabaseFixture::push_operation`]; a pool reference stays an id, and the
//! object is read back with `db.get` after each change (the C++ reference sees
//! the updated object).
//!
//! The `market_history` plugin's LP ticker assertions are ported with the
//! plugin started on the fixture's application, fed each block after it is
//! applied (chain-core keeps a block's operations for an embedder that
//! dispatches the signal afterwards; see `Database::restore_applied_operations`).
//!
//! Two `app-core` surfaces are still missing and are documented where used:
//! `HistoryApi`'s liquidity-pool history methods return `NotImplemented`, so
//! the history queries read the plugin's index with the C++ bounds; and
//! `DatabaseApi::extend_liquidity_pool` does not fill the statistics, so the
//! calls that ask for them assert that error and repeat without them (the
//! ticker contents themselves are checked).

use app_core::config_util::OptionsMap;
use app_core::database_api::DatabaseApi;
use app_core::plugin::AbstractPlugin;
use chain_core::database::{ChainError, Database};
use chain_core::defi::LiquidityPoolObject;
use chain_core::hardfork::{
    hardfork_bsip_86_time, hardfork_core_2350_time, hardfork_core_2604_time,
    hardfork_liquidity_pool_time,
};
use chain_core::helpers::Uint128;
use chain_core::prelude::AbstractObject;
use parity_vectors::database_fixture::{AdditionalAssetOptions, DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check, check_eq, require_throw};
use plugin_account_history::plugin::AccountHistoryPlugin;
use protocol::ops::liquidity_pool::{
    LiquidityPoolCreateOperation, LiquidityPoolDeleteOperation, LiquidityPoolDepositOperation,
    LiquidityPoolExchangeOperation, LiquidityPoolUpdateOperation, LiquidityPoolWithdrawOperation,
};
use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::AssetUpdateOperation;
use protocol::core::base::{
    GenericExchangeOperationResult, GenericOperationResult, OperationResult, TimePointSec,
};
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId, LiquidityPoolId};
use protocol::types::object_id::ObjectIdType;
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::{AppFixture, MarketHistoryHarness, create_uia, propose, try_propose};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn pool(fixture: &DatabaseFixture, id: LiquidityPoolId) -> LiquidityPoolObject {
    fixture
        .db
        .get::<LiquidityPoolObject>(id.to_object_id())
        .unwrap()
        .clone()
}

fn lp_supply(fixture: &DatabaseFixture, share_asset: AssetId) -> i64 {
    fixture
        .asset(share_asset)
        .unwrap()
        .dynamic_data(&fixture.db)
        .unwrap()
        .current_supply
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

fn virtual_value(a: i64, b: i64) -> Uint128 {
    Uint128::new((a as u128).wrapping_mul(b as u128))
}

fn make_create_op(
    account: AccountId,
    asset_a: AssetId,
    asset_b: AssetId,
    share_asset: AssetId,
    taker_fee_percent: u16,
    withdrawal_fee_percent: u16,
) -> LiquidityPoolCreateOperation {
    LiquidityPoolCreateOperation {
        account,
        asset_a,
        asset_b,
        share_asset,
        taker_fee_percent,
        withdrawal_fee_percent,
        ..LiquidityPoolCreateOperation::default()
    }
}

fn try_create_pool(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    asset_a: AssetId,
    asset_b: AssetId,
    share_asset: AssetId,
    taker_fee_percent: u16,
    withdrawal_fee_percent: u16,
) -> Result<LiquidityPoolId, ChainError> {
    let op = make_create_op(
        account,
        asset_a,
        asset_b,
        share_asset,
        taker_fee_percent,
        withdrawal_fee_percent,
    );
    let result = fixture.push_operation(Operation::LiquidityPoolCreate(op))?;
    let OperationResult::Generic(result) = result else {
        return Err(ChainError::Chain(format!(
            "liquidity pool create returned {result:?}"
        )));
    };
    let id = *result
        .new_objects
        .iter()
        .next()
        .expect("a pool create creates the pool object");
    LiquidityPoolId::from_object_id(id).map_err(|error| ChainError::Chain(error.to_string()))
}

#[allow(clippy::too_many_arguments)]
fn create_pool(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    asset_a: AssetId,
    asset_b: AssetId,
    share_asset: AssetId,
    taker_fee_percent: u16,
    withdrawal_fee_percent: u16,
) -> LiquidityPoolId {
    try_create_pool(
        fixture,
        account,
        asset_a,
        asset_b,
        share_asset,
        taker_fee_percent,
        withdrawal_fee_percent,
    )
    .unwrap()
}

fn make_delete_op(account: AccountId, pool: LiquidityPoolId) -> LiquidityPoolDeleteOperation {
    LiquidityPoolDeleteOperation {
        account,
        pool,
        ..LiquidityPoolDeleteOperation::default()
    }
}

fn try_delete_pool(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
) -> Result<GenericOperationResult, ChainError> {
    match fixture.push_operation(Operation::LiquidityPoolDelete(make_delete_op(account, pool)))? {
        OperationResult::Generic(result) => Ok(result),
        other => Err(ChainError::Chain(format!(
            "liquidity pool delete returned {other:?}"
        ))),
    }
}

fn delete_pool(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
) -> GenericOperationResult {
    try_delete_pool(fixture, account, pool).unwrap()
}

fn make_deposit_op(
    account: AccountId,
    pool: LiquidityPoolId,
    amount_a: Asset,
    amount_b: Asset,
) -> LiquidityPoolDepositOperation {
    LiquidityPoolDepositOperation {
        account,
        pool,
        amount_a,
        amount_b,
        ..LiquidityPoolDepositOperation::default()
    }
}

fn try_deposit(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    amount_a: Asset,
    amount_b: Asset,
) -> Result<GenericExchangeOperationResult, ChainError> {
    match fixture.push_operation(Operation::LiquidityPoolDeposit(make_deposit_op(
        account, pool, amount_a, amount_b,
    )))? {
        OperationResult::GenericExchange(result) => Ok(result),
        other => Err(ChainError::Chain(format!(
            "liquidity pool deposit returned {other:?}"
        ))),
    }
}

fn deposit(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    amount_a: Asset,
    amount_b: Asset,
) -> GenericExchangeOperationResult {
    try_deposit(fixture, account, pool, amount_a, amount_b).unwrap()
}

fn make_withdraw_op(
    account: AccountId,
    pool: LiquidityPoolId,
    share_amount: Asset,
) -> LiquidityPoolWithdrawOperation {
    LiquidityPoolWithdrawOperation {
        account,
        pool,
        share_amount,
        ..LiquidityPoolWithdrawOperation::default()
    }
}

fn try_withdraw(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    share_amount: Asset,
) -> Result<GenericExchangeOperationResult, ChainError> {
    match fixture.push_operation(Operation::LiquidityPoolWithdraw(make_withdraw_op(
        account,
        pool,
        share_amount,
    )))? {
        OperationResult::GenericExchange(result) => Ok(result),
        other => Err(ChainError::Chain(format!(
            "liquidity pool withdraw returned {other:?}"
        ))),
    }
}

fn withdraw(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    share_amount: Asset,
) -> GenericExchangeOperationResult {
    try_withdraw(fixture, account, pool, share_amount).unwrap()
}

fn make_exchange_op(
    account: AccountId,
    pool: LiquidityPoolId,
    amount_to_sell: Asset,
    min_to_receive: Asset,
) -> LiquidityPoolExchangeOperation {
    LiquidityPoolExchangeOperation {
        account,
        pool,
        amount_to_sell,
        min_to_receive,
        ..LiquidityPoolExchangeOperation::default()
    }
}

fn try_exchange(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    amount_to_sell: Asset,
    min_to_receive: Asset,
) -> Result<GenericExchangeOperationResult, ChainError> {
    match fixture.push_operation(Operation::LiquidityPoolExchange(make_exchange_op(
        account,
        pool,
        amount_to_sell,
        min_to_receive,
    )))? {
        OperationResult::GenericExchange(result) => Ok(result),
        other => Err(ChainError::Chain(format!(
            "liquidity pool exchange returned {other:?}"
        ))),
    }
}

fn exchange(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    amount_to_sell: Asset,
    min_to_receive: Asset,
) -> GenericExchangeOperationResult {
    try_exchange(fixture, account, pool, amount_to_sell, min_to_receive).unwrap()
}

fn make_update_op(
    account: AccountId,
    pool: LiquidityPoolId,
    taker_fee_percent: Option<u16>,
    withdrawal_fee_percent: Option<u16>,
) -> LiquidityPoolUpdateOperation {
    LiquidityPoolUpdateOperation {
        account,
        pool,
        taker_fee_percent,
        withdrawal_fee_percent,
        ..LiquidityPoolUpdateOperation::default()
    }
}

fn try_update_pool(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    taker_fee_percent: Option<u16>,
    withdrawal_fee_percent: Option<u16>,
) -> Result<(), ChainError> {
    fixture.push_operation_void(Operation::LiquidityPoolUpdate(make_update_op(
        account,
        pool,
        taker_fee_percent,
        withdrawal_fee_percent,
    )))
}

fn update_pool(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    pool: LiquidityPoolId,
    taker_fee_percent: Option<u16>,
    withdrawal_fee_percent: Option<u16>,
) {
    try_update_pool(fixture, account, pool, taker_fee_percent, withdrawal_fee_percent).unwrap()
}

/// The C++ fixture's `price(asset(1, asset_id_type(1)), asset(1))`.
fn test_price() -> Price {
    Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    )
}

/// The object id of a pool's market-history ticker (`5.6.<pool instance>`).
fn ticker_id_of(pool: LiquidityPoolId) -> ObjectIdType {
    plugin_market_history::lp_objects::LiquidityPoolTickerId::new(pool.instance)
        .unwrap()
        .to_object_id()
}

/// The market-history ticker of a pool (`5.6.<pool instance>`).
fn ticker_of(
    fixture: &DatabaseFixture,
    pool: LiquidityPoolId,
) -> plugin_market_history::lp_objects::LiquidityPoolTickerObject {
    let id =
        plugin_market_history::lp_objects::LiquidityPoolTickerId::new(pool.instance).unwrap();
    fixture
        .db
        .get::<plugin_market_history::lp_objects::LiquidityPoolTickerObject>(id.to_object_id())
        .unwrap()
        .clone()
}

fn advance(fixture: &mut DatabaseFixture, timestamp: TimePointSec) {
    fixture.generate_blocks_until(timestamp, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
}

/// `liquidity_pool_tests/liquidity_pool_hardfork_time_test`.
#[test]
fn liquidity_pool_hardfork_time_test() {
    let mut fixture = fixture_for("liquidity_pool_hardfork_time_test", "liquidity_pool_tests");
    // Proceed to a recent hard fork.
    advance(&mut fixture, hardfork_bsip_86_time());
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, sam);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd = fixture.create_user_issued_asset("MYUSD").unwrap();
    let lpa = create_uia(
        &mut fixture,
        "LPATEST",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    // Before the hard fork, unable to create a liquidity pool or transact
    // against one, or do any of them with proposals.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, lpa, 0, 0));

    let tmp_lp_id = LiquidityPoolId::default();
    require_throw!(try_delete_pool(&mut fixture, sam.id, tmp_lp_id));
    require_throw!(try_deposit(
        &mut fixture,
        sam.id,
        tmp_lp_id,
        core(100),
        Asset::new(100, usd)
    ));
    require_throw!(try_withdraw(
        &mut fixture,
        sam.id,
        tmp_lp_id,
        Asset::new(100, lpa)
    ));
    require_throw!(try_exchange(
        &mut fixture,
        sam.id,
        tmp_lp_id,
        core(100),
        Asset::new(100, usd)
    ));

    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolCreate(make_create_op(sam.id, core_id, usd, lpa, 0, 0)),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolDelete(make_delete_op(sam.id, tmp_lp_id)),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolDeposit(make_deposit_op(
            sam.id,
            tmp_lp_id,
            core(100),
            Asset::new(100, usd)
        )),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolWithdraw(make_withdraw_op(
            sam.id,
            tmp_lp_id,
            Asset::new(100, lpa)
        )),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolExchange(make_exchange_op(
            sam.id,
            tmp_lp_id,
            core(100),
            Asset::new(100, usd)
        )),
        sam.id
    ));
}

/// `liquidity_pool_tests/liquidity_pool_update_hardfork_time_test`.
#[test]
fn liquidity_pool_update_hardfork_time_test() {
    let mut fixture = fixture_for(
        "liquidity_pool_update_hardfork_time_test",
        "liquidity_pool_tests",
    );
    advance(&mut fixture, hardfork_liquidity_pool_time());

    actors!(fixture, sam);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd = fixture.create_user_issued_asset("MYUSD").unwrap();
    let lpa = create_uia(
        &mut fixture,
        "LPATEST",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    let lp_id = create_pool(&mut fixture, sam.id, core_id, usd, lpa, 0, 0);

    // Before the update hard fork, unable to update a liquidity pool or
    // update with proposals.
    require_throw!(try_update_pool(&mut fixture, sam.id, lp_id, Some(1), None));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(sam.id, lp_id, Some(1), None)),
        sam.id
    ));
}

/// `liquidity_pool_tests/liquidity_pool_update_test`.
#[test]
fn liquidity_pool_update_test() {
    let mut fixture = fixture_for("liquidity_pool_update_test", "liquidity_pool_tests");
    advance(&mut fixture, hardfork_core_2604_time());

    actors!(fixture, sam, ted);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(ted.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, usd)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd)).unwrap();

    let lpa1 = create_uia(
        &mut fixture,
        "LPATEST1",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let lpa2 = create_uia(
        &mut fixture,
        "LPATEST2",
        ted.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    let lpo1 = create_pool(&mut fixture, sam.id, core_id, usd, lpa1, 0, 0);

    {
        let object = pool(&fixture, lpo1);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 0);
        check_eq!(object.balance_b, 0);
        check_eq!(object.share_asset, lpa1);
        check_eq!(object.taker_fee_percent, 0);
        check_eq!(object.withdrawal_fee_percent, 0);
        check_eq!(object.virtual_value, virtual_value(0, 0));
    }

    deposit(&mut fixture, sam.id, lpo1, core(10), Asset::new(20, usd));

    {
        let object = pool(&fixture, lpo1);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 10);
        check_eq!(object.balance_b, 20);
        check_eq!(object.share_asset, lpa1);
        check_eq!(object.taker_fee_percent, 0);
        check_eq!(object.withdrawal_fee_percent, 0);
        check_eq!(object.virtual_value, virtual_value(10, 20));
    }

    let lpo2 = create_pool(&mut fixture, ted.id, core_id, usd, lpa2, 1, 2);

    {
        let object = pool(&fixture, lpo2);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 0);
        check_eq!(object.balance_b, 0);
        check_eq!(object.share_asset, lpa2);
        check_eq!(object.taker_fee_percent, 1);
        check_eq!(object.withdrawal_fee_percent, 2);
        check_eq!(object.virtual_value, virtual_value(0, 0));
    }

    // Able to propose.
    {
        let op = make_update_op(sam.id, lpo1, Some(1), None);
        propose(&mut fixture, Operation::LiquidityPoolUpdate(op), sam.id);
    }

    // Unable to update a liquidity pool with invalid data.
    // Update nothing.
    require_throw!(try_update_pool(&mut fixture, sam.id, lpo1, None, None));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(sam.id, lpo1, None, None)),
        sam.id
    ));
    // Non-zero withdrawal fee.
    require_throw!(try_update_pool(&mut fixture, sam.id, lpo1, None, Some(1)));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(sam.id, lpo1, None, Some(1))),
        sam.id
    ));
    require_throw!(try_update_pool(&mut fixture, sam.id, lpo1, Some(0), Some(1)));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(sam.id, lpo1, Some(0), Some(1))),
        sam.id
    ));
    // Taker fee exceeds 100%.
    require_throw!(try_update_pool(&mut fixture, sam.id, lpo1, Some(10001), None));
    require_throw!(try_update_pool(&mut fixture, sam.id, lpo1, Some(10001), Some(0)));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(sam.id, lpo1, Some(10001), None)),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(sam.id, lpo1, Some(10001), Some(0))),
        sam.id
    ));
    // Owner mismatch (able to propose).
    require_throw!(try_update_pool(&mut fixture, ted.id, lpo1, Some(1), None));
    propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(ted.id, lpo1, Some(1), None)),
        ted.id,
    );
    // Updating the taker fee when the withdrawal fee is non-zero (able to
    // propose).
    require_throw!(try_update_pool(&mut fixture, ted.id, lpo2, Some(1), None));
    propose(
        &mut fixture,
        Operation::LiquidityPoolUpdate(make_update_op(ted.id, lpo2, Some(1), None)),
        ted.id,
    );

    // Sam is able to update lpo1.
    update_pool(&mut fixture, sam.id, lpo1, Some(2), Some(0));
    {
        let object = pool(&fixture, lpo1);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 10);
        check_eq!(object.balance_b, 20);
        check_eq!(object.share_asset, lpa1);
        check_eq!(object.taker_fee_percent, 2);
        check_eq!(object.withdrawal_fee_percent, 0);
        check_eq!(object.virtual_value, virtual_value(10, 20));
    }

    update_pool(&mut fixture, sam.id, lpo1, Some(1), None);
    {
        let object = pool(&fixture, lpo1);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 10);
        check_eq!(object.balance_b, 20);
        check_eq!(object.share_asset, lpa1);
        check_eq!(object.taker_fee_percent, 1);
        check_eq!(object.withdrawal_fee_percent, 0);
        check_eq!(object.virtual_value, virtual_value(10, 20));
    }

    // Ted is able to update lpo2 if the withdrawal fee becomes 0.
    update_pool(&mut fixture, ted.id, lpo2, Some(2), Some(0));
    {
        let object = pool(&fixture, lpo2);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 0);
        check_eq!(object.balance_b, 0);
        check_eq!(object.share_asset, lpa2);
        check_eq!(object.taker_fee_percent, 2);
        check_eq!(object.withdrawal_fee_percent, 0);
        check_eq!(object.virtual_value, virtual_value(0, 0));
    }

    fixture.generate_block();
}

/// `liquidity_pool_tests/liquidity_pool_create_delete_proposal_test`.
#[test]
fn liquidity_pool_create_delete_proposal_test() {
    let mut fixture = fixture_for(
        "liquidity_pool_create_delete_proposal_test",
        "liquidity_pool_tests",
    );
    advance(&mut fixture, hardfork_liquidity_pool_time());

    actors!(fixture, sam, ted);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(ted.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, usd)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd)).unwrap();

    let lpa = create_uia(
        &mut fixture,
        "LPATEST",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let lpa1 = create_uia(
        &mut fixture,
        "LPATESTA",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let lpa2 = create_uia(
        &mut fixture,
        "LPATESTB",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let lpa3 = create_uia(
        &mut fixture,
        "LPATESTC",
        sam.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    let ted_lpa = create_uia(
        &mut fixture,
        "LPATED",
        ted.id,
        protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    let mpa = fixture
        .create_bitasset(
            "MPATEST",
            sam.id,
            100,
            protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            protocol::asset::asset::ShareType::new(protocol::types::config::MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();
    let pm = fixture
        .create_prediction_market(
            "PMTEST",
            sam.id,
            100,
            protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE,
            // The C++ header's default: the precision must equal the backing
            // asset's (core is 5).
            protocol::types::config::BLOCKCHAIN_PRECISION_DIGITS,
            AssetId::default(),
        )
        .unwrap();

    check!(!fixture
        .asset(lpa1)
        .unwrap()
        .is_liquidity_pool_share_asset());

    let pm_instance = fixture.asset(pm).unwrap().base.id.instance();
    let no_asset_id1 = AssetId::new(pm_instance + 100).unwrap();
    let no_asset_id2 = AssetId::new(pm_instance + 200).unwrap();
    check!(fixture
        .db
        .find::<chain_core::asset::AssetObject>(no_asset_id1.to_object_id())
        .unwrap()
        .is_none());
    check!(fixture
        .db
        .find::<chain_core::asset::AssetObject>(no_asset_id2.to_object_id())
        .unwrap()
        .is_none());

    // Able to propose.
    {
        let tmp_lp_id = LiquidityPoolId::default();
        propose(
            &mut fixture,
            Operation::LiquidityPoolCreate(make_create_op(sam.id, core_id, usd, lpa, 0, 0)),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::LiquidityPoolDelete(make_delete_op(sam.id, tmp_lp_id)),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::LiquidityPoolDeposit(make_deposit_op(
                sam.id,
                tmp_lp_id,
                core(100),
                Asset::new(100, usd),
            )),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::LiquidityPoolWithdraw(make_withdraw_op(
                sam.id,
                tmp_lp_id,
                Asset::new(100, lpa),
            )),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::LiquidityPoolExchange(make_exchange_op(
                sam.id,
                tmp_lp_id,
                core(100),
                Asset::new(100, usd),
            )),
            sam.id,
        );
    }

    // Able to create liquidity pools with valid data.
    let lpo1 = create_pool(&mut fixture, sam.id, core_id, usd, lpa1, 0, 0);
    {
        let object = pool(&fixture, lpo1);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 0);
        check_eq!(object.balance_b, 0);
        check_eq!(object.share_asset, lpa1);
        check_eq!(object.taker_fee_percent, 0);
        check_eq!(object.withdrawal_fee_percent, 0);
        check_eq!(object.virtual_value, virtual_value(0, 0));
    }
    check!(fixture
        .asset(lpa1)
        .unwrap()
        .is_liquidity_pool_share_asset());
    check_eq!(
        fixture.asset(lpa1).unwrap().for_liquidity_pool,
        Some(lpo1)
    );

    let lpo2 = create_pool(&mut fixture, sam.id, core_id, usd, lpa2, 200, 300);
    {
        let object = pool(&fixture, lpo2);
        check_eq!(object.asset_a, core_id);
        check_eq!(object.asset_b, usd);
        check_eq!(object.balance_a, 0);
        check_eq!(object.balance_b, 0);
        check_eq!(object.share_asset, lpa2);
        check_eq!(object.taker_fee_percent, 200);
        check_eq!(object.withdrawal_fee_percent, 300);
        check_eq!(object.virtual_value, virtual_value(0, 0));
    }
    check!(fixture
        .asset(lpa2)
        .unwrap()
        .is_liquidity_pool_share_asset());
    check_eq!(
        fixture.asset(lpa2).unwrap().for_liquidity_pool,
        Some(lpo2)
    );

    let lpo3 = create_pool(&mut fixture, sam.id, usd, mpa, lpa3, 50, 50);
    {
        let object = pool(&fixture, lpo3);
        check_eq!(object.asset_a, usd);
        check_eq!(object.asset_b, mpa);
        check_eq!(object.balance_a, 0);
        check_eq!(object.balance_b, 0);
        check_eq!(object.share_asset, lpa3);
        check_eq!(object.taker_fee_percent, 50);
        check_eq!(object.withdrawal_fee_percent, 50);
        check_eq!(object.virtual_value, virtual_value(0, 0));
    }
    check!(fixture
        .asset(lpa3)
        .unwrap()
        .is_liquidity_pool_share_asset());
    check_eq!(
        fixture.asset(lpa3).unwrap().for_liquidity_pool,
        Some(lpo3)
    );

    // Unable to create a liquidity pool with invalid data.
    // The same assets in the pool.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, core_id, lpa, 0, 0));
    require_throw!(try_create_pool(&mut fixture, sam.id, usd, usd, lpa, 0, 0));
    // The id of the first asset is greater.
    require_throw!(try_create_pool(&mut fixture, sam.id, usd, core_id, lpa, 0, 0));
    // The share asset is one of the assets in the pool.
    require_throw!(try_create_pool(&mut fixture, sam.id, usd, lpa, lpa, 0, 0));
    require_throw!(try_create_pool(&mut fixture, sam.id, lpa, pm, lpa, 0, 0));
    // Percentage too big.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, lpa, 10001, 0));
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, lpa, 0, 10001));
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, lpa, 10001, 10001));
    // Asset does not exist.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, no_asset_id1, 0, 0));
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, no_asset_id1, lpa, 0, 0));
    require_throw!(try_create_pool(&mut fixture, sam.id, no_asset_id1, no_asset_id2, lpa, 0, 0));
    // The account does not own the share asset.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, ted_lpa, 0, 0));
    // The share asset is an MPA or a PM.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, mpa, 0, 0));
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, pm, 0, 0));
    // The share asset is already bound to a liquidity pool.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, usd, lpa1, 0, 0));
    // Current supply of the share asset is not zero.
    require_throw!(try_create_pool(&mut fixture, sam.id, core_id, lpa, usd, 0, 0));

    // Unable to issue a liquidity pool share asset.
    require_throw!(fixture.issue_uia(sam.id, Asset::new(1, lpa1)));

    // Sam is able to delete an empty pool owned by him.
    let result = delete_pool(&mut fixture, sam.id, lpo1);
    check!(!fixture
        .db
        .find::<LiquidityPoolObject>(lpo1.to_object_id())
        .unwrap()
        .is_some());
    check!(!fixture
        .asset(lpa1)
        .unwrap()
        .is_liquidity_pool_share_asset());
    check_eq!(result.new_objects.len(), 0usize);
    check_eq!(result.updated_objects.len(), 1usize);
    check_eq!(
        *result.updated_objects.iter().next().unwrap(),
        lpa1.to_object_id()
    );
    check_eq!(result.removed_objects.len(), 1usize);
    check_eq!(
        *result.removed_objects.iter().next().unwrap(),
        lpo1.to_object_id()
    );

    // Other pools are still there.
    check!(fixture
        .db
        .find::<LiquidityPoolObject>(lpo2.to_object_id())
        .unwrap()
        .is_some());
    check!(fixture
        .db
        .find::<LiquidityPoolObject>(lpo3.to_object_id())
        .unwrap()
        .is_some());

    // Ted is not able to delete a pool that does not exist, or one owned by
    // Sam.
    require_throw!(try_delete_pool(&mut fixture, ted.id, lpo1));
    require_throw!(try_delete_pool(&mut fixture, ted.id, lpo2));

    // The asset is now a simple asset: able to issue.
    fixture.issue_uia(sam.id, Asset::new(1, lpa1)).unwrap();

    fixture.generate_block();
}

/// `liquidity_pool_tests/liquidity_pool_deposit_withdrawal_test`.
#[test]
fn liquidity_pool_deposit_withdrawal_test() {
    let mut fixture = fixture_for(
        "liquidity_pool_deposit_withdrawal_test",
        "liquidity_pool_tests",
    );
    advance(&mut fixture, hardfork_liquidity_pool_time());

    actors!(fixture, sam, ted);
    let sam_id = sam.id;
    let ted_id = ted.id;

    let mut eur_options = AdditionalAssetOptions::default();
    eur_options.value.taker_fee_percent = Some(50); // 0.5% taker fee
    let mut usd_options = AdditionalAssetOptions::default();
    usd_options.value.taker_fee_percent = Some(80); // 0.8% taker fee

    let eur_id = fixture
        .create_user_issued_asset_with(
            "MYEUR",
            sam_id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            test_price(),
            4,
            20,
            eur_options,
        )
        .unwrap();
    let usd_id = fixture
        .create_user_issued_asset_with(
            "MYUSD",
            ted_id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            test_price(),
            4,
            30,
            usd_options,
        )
        .unwrap();
    let lpa_id = create_uia(
        &mut fixture,
        "LPATEST",
        sam_id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    let core_id = AssetId::default();
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam_id, core(init_amount)).unwrap();
    fixture.fund(ted_id, core(init_amount)).unwrap();
    fixture.issue_uia(sam_id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(ted_id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(sam_id, Asset::new(init_amount, usd_id)).unwrap();
    fixture.issue_uia(ted_id, Asset::new(init_amount, usd_id)).unwrap();

    let mut expected_balance_sam_eur = init_amount;
    let mut expected_balance_sam_usd = init_amount;
    let mut expected_balance_sam_lpa = 0i64;
    let mut expected_balance_ted_eur = init_amount;
    let mut expected_balance_ted_usd = init_amount;
    let mut expected_balance_ted_lpa = 0i64;

    macro_rules! check_balances {
        () => {{
            check_eq!(fixture.get_balance(sam_id, eur_id), expected_balance_sam_eur);
            check_eq!(fixture.get_balance(sam_id, usd_id), expected_balance_sam_usd);
            check_eq!(fixture.get_balance(sam_id, lpa_id), expected_balance_sam_lpa);
            check_eq!(fixture.get_balance(ted_id, eur_id), expected_balance_ted_eur);
            check_eq!(fixture.get_balance(ted_id, usd_id), expected_balance_ted_usd);
            check_eq!(fixture.get_balance(ted_id, lpa_id), expected_balance_ted_lpa);
        }};
    }

    check_balances!();

    let mut expected_pool_balance_a = 0i64;
    let mut expected_pool_balance_b = 0i64;
    let mut expected_lp_supply = 0i64;

    let mut harness = MarketHistoryHarness::start(&mut fixture);

    // Create a liquidity pool.
    let lp_id = create_pool(&mut fixture, sam_id, eur_id, usd_id, lpa_id, 200, 300);

    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.asset_a, eur_id);
        check_eq!(lpo.asset_b, usd_id);
        check_eq!(lpo.share_asset, lpa_id);
        check_eq!(lpo.taker_fee_percent, 200);
        check_eq!(lpo.withdrawal_fee_percent, 300);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);
    check!(fixture.asset(lpa_id).unwrap().is_liquidity_pool_share_asset());
    check_eq!(fixture.asset(lpa_id).unwrap().for_liquidity_pool, Some(lp_id));

    check_balances!();

    // Unable to deposit to a liquidity pool with invalid data.
    // Non-positive amounts.
    for i in -1i64..=1 {
        for j in -1i64..=1 {
            if i > 0 && j > 0 {
                continue;
            }
            require_throw!(try_deposit(
                &mut fixture,
                sam_id,
                lp_id,
                Asset::new(i, eur_id),
                Asset::new(j, usd_id)
            ));
        }
    }
    // Insufficient balance.
    require_throw!(try_deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(init_amount + 1, eur_id),
        Asset::new(1, usd_id)
    ));
    require_throw!(try_deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(1, eur_id),
        Asset::new(init_amount + 1, usd_id)
    ));
    // Asset id mismatch.
    require_throw!(try_deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(1, core_id),
        Asset::new(1, usd_id)
    ));
    require_throw!(try_deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(1, eur_id),
        Asset::new(1, lpa_id)
    ));
    require_throw!(try_deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(1, usd_id),
        Asset::new(1, eur_id)
    ));
    // Non-existent pool.
    let missing_pool = LiquidityPoolId::new(lp_id.instance + 1).unwrap();
    require_throw!(try_deposit(
        &mut fixture,
        sam_id,
        missing_pool,
        Asset::new(1, eur_id),
        Asset::new(1, usd_id)
    ));
    // Pool empty but not the owner depositing.
    require_throw!(try_deposit(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(1, eur_id),
        Asset::new(1, usd_id)
    ));

    // The owner is able to do the initial deposit.
    let result = deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(1000, eur_id),
        Asset::new(1200, usd_id),
    );
    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(1000, eur_id));
    check!(result.paid[1] == Asset::new(1200, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(1200, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a = 1000;
    expected_pool_balance_b = 1200;
    expected_lp_supply = 1200;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= 1000;
    expected_balance_sam_usd -= 1200;
    expected_balance_sam_lpa += 1200;
    check_balances!();

    // Unable to delete a pool that is not empty.
    require_throw!(try_delete_pool(&mut fixture, sam_id, lp_id));

    // Sam tries to deposit more.
    let result = deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(200, eur_id),
        Asset::new(120, usd_id),
    );
    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(100, eur_id));
    check!(result.paid[1] == Asset::new(120, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(120, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a += 100;
    expected_pool_balance_b += 120;
    expected_lp_supply += 120;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= 100;
    expected_balance_sam_usd -= 120;
    expected_balance_sam_lpa += 120;
    check_balances!();

    // Unable to reserve all the supply of the LP token.
    require_throw!(fixture.reserve_asset(
        sam_id,
        Asset::new(expected_balance_sam_lpa, lpa_id)
    ));

    // Ted deposits.
    let result = deposit(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(12347, eur_id),
        Asset::new(56890, usd_id),
    );

    let mut new_lp_supply = 14816i64; // 1320 * 12347 / 1100, round down
    let mut new_a = 12347i64;
    let mut new_b = 14816i64;

    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(new_a, eur_id));
    check!(result.paid[1] == Asset::new(new_b, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(new_lp_supply, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a += new_a; // 13447
    expected_pool_balance_b += new_b; // 16136
    expected_lp_supply += new_lp_supply; // 16136
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_ted_eur -= new_a;
    expected_balance_ted_usd -= new_b;
    expected_balance_ted_lpa += new_lp_supply;
    check_balances!();

    // Unable to withdraw with invalid data.
    // Non-positive amount.
    require_throw!(try_withdraw(&mut fixture, ted_id, lp_id, Asset::new(-1, lpa_id)));
    require_throw!(try_withdraw(&mut fixture, ted_id, lp_id, Asset::new(0, lpa_id)));
    // Insufficient balance.
    require_throw!(try_withdraw(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(expected_balance_ted_lpa + 1, lpa_id)
    ));
    // Asset id mismatch.
    require_throw!(try_withdraw(&mut fixture, ted_id, lp_id, Asset::new(10, core_id)));
    require_throw!(try_withdraw(&mut fixture, ted_id, lp_id, Asset::new(10, usd_id)));
    require_throw!(try_withdraw(&mut fixture, ted_id, lp_id, Asset::new(10, eur_id)));
    // Non-existent pool.
    require_throw!(try_withdraw(&mut fixture, ted_id, missing_pool, Asset::new(10, usd_id)));

    // Ted reserves some LP tokens.
    fixture
        .reserve_asset(ted_id, Asset::new(14810, lpa_id))
        .unwrap();

    expected_lp_supply -= 14810; // 1326
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);
    expected_balance_ted_lpa -= 14810; // 6
    check_balances!();

    // Ted fails to deposit with amounts that are too small.
    require_throw!(try_deposit(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(8, eur_id),
        Asset::new(8, usd_id)
    ));

    // Ted deposits again.
    let result = deposit(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(12347, eur_id),
        Asset::new(56890, usd_id),
    );

    new_lp_supply = 1217; // 1326 * 12347 / 13447, round down
    new_a = 12342; // 1217 * 13447 / 1326, round up
    new_b = 14810; // 1217 * 16136 / 1326, round up

    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(new_a, eur_id));
    check!(result.paid[1] == Asset::new(new_b, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(new_lp_supply, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a += new_a; // 25789
    expected_pool_balance_b += new_b; // 30946
    expected_lp_supply += new_lp_supply; // 2543
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_ted_eur -= new_a;
    expected_balance_ted_usd -= new_b;
    expected_balance_ted_lpa += new_lp_supply;
    check_balances!();

    // Ted withdraws some LP tokens.
    let result = withdraw(&mut fixture, ted_id, lp_id, Asset::new(7, lpa_id));

    new_lp_supply = -7;
    new_a = -68; // 7 * 25789 / 2543 = 70, minus the 3% withdrawal fee (2)
    new_b = -83; // 7 * 30946 / 2543 = 85, minus the 3% withdrawal fee (2)

    check_eq!(result.paid.len(), 1usize);
    check!(result.paid[0] == Asset::new(-new_lp_supply, lpa_id));
    check_eq!(result.received.len(), 2usize);
    check!(result.received[0] == Asset::new(-new_a, eur_id));
    check!(result.received[1] == Asset::new(-new_b, usd_id));
    check_eq!(result.fees.len(), 2usize);
    check!(result.fees[0] == Asset::new(2, eur_id));
    check!(result.fees[1] == Asset::new(2, usd_id));

    expected_pool_balance_a += new_a; // 25721
    expected_pool_balance_b += new_b; // 30863
    expected_lp_supply += new_lp_supply; // 2536
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_ted_eur -= new_a;
    expected_balance_ted_usd -= new_b;
    expected_balance_ted_lpa += new_lp_supply;
    check_balances!();

    // Ted reserves the rest of the LP tokens.
    fixture
        .reserve_asset(ted_id, Asset::new(expected_balance_ted_lpa, lpa_id))
        .unwrap();

    expected_lp_supply -= expected_balance_ted_lpa; // 1320
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);
    expected_balance_ted_lpa = 0;
    check_balances!();

    // Sam withdraws all.
    let result = withdraw(&mut fixture, sam_id, lp_id, Asset::new(1320, lpa_id));

    new_lp_supply = -1320;
    new_a = -25721;
    new_b = -30863;

    check_eq!(result.paid.len(), 1usize);
    check!(result.paid[0] == Asset::new(-new_lp_supply, lpa_id));
    check_eq!(result.received.len(), 2usize);
    check!(result.received[0] == Asset::new(-new_a, eur_id));
    check!(result.received[1] == Asset::new(-new_b, usd_id));
    check_eq!(result.fees.len(), 2usize);
    check!(result.fees[0] == Asset::new(0, eur_id));
    check!(result.fees[1] == Asset::new(0, usd_id));

    expected_pool_balance_a = 0;
    expected_pool_balance_b = 0;
    expected_lp_supply = 0;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= new_a;
    expected_balance_sam_usd -= new_b;
    expected_balance_sam_lpa += new_lp_supply; // 0
    check_balances!();

    // Prepare for the asset update.
    let mut auop = AssetUpdateOperation {
        issuer: sam_id,
        asset_to_update: lpa_id,
        new_options: fixture.asset(lpa_id).unwrap().options.clone(),
        ..AssetUpdateOperation::default()
    };

    // Set max supply to a smaller number.
    auop.new_options.max_supply = protocol::asset::asset::ShareType::new(2000);
    fixture.push_operation_void(Operation::AssetUpdate(auop.clone())).unwrap();
    check_eq!(fixture.asset(lpa_id).unwrap().options.max_supply, 2000);

    // Unable to do an initial deposit that would create more than the max
    // supply.
    require_throw!(try_deposit(&mut fixture, sam_id, lp_id, Asset::new(2001, eur_id), Asset::new(100, usd_id)));
    require_throw!(try_deposit(&mut fixture, sam_id, lp_id, Asset::new(100, eur_id), Asset::new(2001, usd_id)));
    require_throw!(try_deposit(&mut fixture, sam_id, lp_id, Asset::new(2001, eur_id), Asset::new(2001, usd_id)));

    // Able to deposit less.
    let result = deposit(&mut fixture, sam_id, lp_id, Asset::new(1000, eur_id), Asset::new(1200, usd_id));
    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(1000, eur_id));
    check!(result.paid[1] == Asset::new(1200, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(1200, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a = 1000;
    expected_pool_balance_b = 1200;
    expected_lp_supply = 1200;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= 1000;
    expected_balance_sam_usd -= 1200;
    expected_balance_sam_lpa += 1200;
    check_balances!();

    // Try to deposit more to create more than max supply: capped at max
    // supply.
    let result = deposit(&mut fixture, sam_id, lp_id, Asset::new(1000, eur_id), Asset::new(1200, usd_id));

    new_lp_supply = 800; // 2000 - 1200
    new_a = 667; // 800 * 1000 / 1200, round up
    new_b = 800;

    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(new_a, eur_id));
    check!(result.paid[1] == Asset::new(new_b, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(new_lp_supply, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a += new_a;
    expected_pool_balance_b += new_b;
    expected_lp_supply = 2000;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= new_a;
    expected_balance_sam_usd -= new_b;
    expected_balance_sam_lpa += new_lp_supply;
    check_balances!();

    // Unable to deposit more.
    require_throw!(try_deposit(&mut fixture, sam_id, lp_id, Asset::new(2, eur_id), Asset::new(2, usd_id)));

    // Set max supply to a bigger number.
    auop.new_options.max_supply = protocol::asset::asset::ShareType::new(3000);
    fixture.push_operation_void(Operation::AssetUpdate(auop.clone())).unwrap();
    check_eq!(fixture.asset(lpa_id).unwrap().options.max_supply, 3000);

    // Able to deposit more.
    deposit(&mut fixture, sam_id, lp_id, Asset::new(2, eur_id), Asset::new(2, usd_id));

    // Update a flag to disable the creation of new supply.
    auop.new_options.flags |= IssuerPermissions::DISABLE_NEW_SUPPLY;
    fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    check!(!fixture.asset(lpa_id).unwrap().can_create_new_supply());

    // Unable to deposit more.
    require_throw!(try_deposit(&mut fixture, sam_id, lp_id, Asset::new(2, eur_id), Asset::new(2, usd_id)));

    harness.generate_block(&mut fixture);

    {
        let ticker = ticker_of(&fixture, lp_id);
        check_eq!(ticker._24h_deposit_count, 7u32);
        check_eq!(ticker.total_deposit_count, 7u64);
        check_eq!(ticker._24h_withdrawal_count, 2u32);
        check_eq!(ticker.total_withdrawal_count, 2u64);
    }

    let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 2 * 86400);
    harness.generate_until(&mut fixture, target);

    {
        let ticker = ticker_of(&fixture, lp_id);
        check_eq!(ticker._24h_deposit_count, 0u32);
        check_eq!(ticker.total_deposit_count, 7u64);
        check_eq!(ticker._24h_withdrawal_count, 0u32);
        check_eq!(ticker.total_withdrawal_count, 2u64);
    }
}

/// `liquidity_pool_history` index query, the body of the plugin's
/// `get_liquidity_pool_history` with the default limit.
fn lp_history(
    fixture: &DatabaseFixture,
    pool_id: LiquidityPoolId,
    start: Option<TimePointSec>,
    stop: Option<TimePointSec>,
    limit: Option<u32>,
    operation_type: Option<i64>,
) -> Vec<plugin_market_history::lp_objects::LiquidityPoolHistoryObject> {
    use plugin_market_history::lp_objects::{
        LiquidityPoolHistoryIndex, PoolOpTypeTimeKey, PoolTimeKey,
    };
    use std::cmp::Reverse;

    let limit = limit.unwrap_or(101);
    let index = fixture.db.get_index_type::<LiquidityPoolHistoryIndex>().unwrap();
    let mut result = Vec::new();
    if limit == 0 || (start.is_some() && stop.is_some() && start.unwrap() <= stop.unwrap()) {
        return result;
    }
    if let Some(op_type) = operation_type {
        let max_time = Reverse(TimePointSec::new(u32::MAX));
        let start_bound: PoolOpTypeTimeKey = match start {
            Some(s) => (pool_id, op_type, Reverse(s), Reverse(u64::MAX)),
            None => (pool_id, op_type, max_time, Reverse(u64::MAX)),
        };
        let stop_bound: Option<PoolOpTypeTimeKey> =
            stop.map(|s| (pool_id, op_type, Reverse(s), Reverse(u64::MAX)));
        for (key, id) in index.indices().by_pool_op_type_time.range(start_bound..) {
            match &stop_bound {
                Some(bound) => {
                    if *key >= *bound {
                        break;
                    }
                }
                None => {
                    if key.0 != pool_id || key.1 != op_type {
                        break;
                    }
                }
            }
            if result.len() >= limit as usize {
                break;
            }
            if let Some(object) = index.indices().get(*id) {
                result.push(object.clone());
            }
        }
    } else {
        let max_time = Reverse(TimePointSec::new(u32::MAX));
        let start_bound: PoolTimeKey = match start {
            Some(s) => (pool_id, Reverse(s), Reverse(u64::MAX)),
            None => (pool_id, max_time, Reverse(u64::MAX)),
        };
        let stop_bound: Option<PoolTimeKey> =
            stop.map(|s| (pool_id, Reverse(s), Reverse(u64::MAX)));
        for (key, id) in index.indices().by_pool_time.range(start_bound..) {
            match &stop_bound {
                Some(bound) => {
                    if *key >= *bound {
                        break;
                    }
                }
                None => {
                    if key.0 != pool_id {
                        break;
                    }
                }
            }
            if result.len() >= limit as usize {
                break;
            }
            if let Some(object) = index.indices().get(*id) {
                result.push(object.clone());
            }
        }
    }
    result
}

/// `liquidity_pool_history` index query, the body of the plugin's
/// `get_liquidity_pool_history_by_sequence` with the default limit.
fn lp_history_by_sequence(
    fixture: &DatabaseFixture,
    pool_id: LiquidityPoolId,
    start: Option<u64>,
    stop: Option<TimePointSec>,
    limit: Option<u32>,
    operation_type: Option<i64>,
) -> Vec<plugin_market_history::lp_objects::LiquidityPoolHistoryObject> {
    use plugin_market_history::lp_objects::LiquidityPoolHistoryIndex;
    use std::cmp::Reverse;

    let limit = limit.unwrap_or(101);
    let index = fixture.db.get_index_type::<LiquidityPoolHistoryIndex>().unwrap();
    let mut result = Vec::new();
    if limit == 0 {
        return result;
    }
    if let Some(op_type) = operation_type {
        let max_seq = Reverse(u64::MAX);
        let start_bound = match start {
            Some(s) => (pool_id, op_type, Reverse(s)),
            None => (pool_id, op_type, max_seq),
        };
        let first = index
            .indices()
            .by_pool_op_type_seq
            .range(start_bound..)
            .next()
            .map(|(key, id)| (*key, *id));
        let Some((first_key, first_id)) = first else {
            return result;
        };
        if first_key.0 != pool_id || first_key.1 != op_type {
            return result;
        }
        let first_object = index.indices().get(first_id).expect("indexed history");
        if let Some(stop) = stop {
            if first_object.time <= stop {
                return result;
            }
        }
        let stop_id = match stop {
            Some(s) => index
                .indices()
                .by_pool_op_type_time
                .range((pool_id, op_type, Reverse(s), Reverse(u64::MAX))..)
                .next()
                .map(|(_, id)| *id),
            None => None,
        };
        for (key, id) in index.indices().by_pool_op_type_seq.range(start_bound..) {
            if key.0 != pool_id || key.1 != op_type {
                break;
            }
            if Some(*id) == stop_id {
                break;
            }
            if result.len() >= limit as usize {
                break;
            }
            if let Some(object) = index.indices().get(*id) {
                result.push(object.clone());
            }
        }
    } else {
        let max_seq = Reverse(u64::MAX);
        let start_bound = match start {
            Some(s) => (pool_id, Reverse(s)),
            None => (pool_id, max_seq),
        };
        let first = index
            .indices()
            .by_pool_seq
            .range(start_bound..)
            .next()
            .map(|(key, id)| (*key, *id));
        let Some((first_key, first_id)) = first else {
            return result;
        };
        if first_key.0 != pool_id {
            return result;
        }
        let first_object = index.indices().get(first_id).expect("indexed history");
        if let Some(stop) = stop {
            if first_object.time <= stop {
                return result;
            }
        }
        let stop_id = match stop {
            Some(s) => index
                .indices()
                .by_pool_time
                .range((pool_id, Reverse(s), Reverse(u64::MAX))..)
                .next()
                .map(|(_, id)| *id),
            None => None,
        };
        for (key, id) in index.indices().by_pool_seq.range(start_bound..) {
            if key.0 != pool_id {
                break;
            }
            if Some(*id) == stop_id {
                break;
            }
            if result.len() >= limit as usize {
                break;
            }
            if let Some(object) = index.indices().get(*id) {
                result.push(object.clone());
            }
        }
    }
    result
}

/// `liquidity_pool_tests/liquidity_pool_exchange_test`.
#[test]
fn liquidity_pool_exchange_test() {
    let mut fixture = fixture_for("liquidity_pool_exchange_test", "liquidity_pool_tests");
    advance(&mut fixture, hardfork_liquidity_pool_time());

    actors!(fixture, sam, ted);
    let sam_id = sam.id;
    let ted_id = ted.id;

    let mut eur_options = AdditionalAssetOptions::default();
    eur_options.value.taker_fee_percent = Some(50); // 0.5% taker fee
    let mut usd_options = AdditionalAssetOptions::default();
    usd_options.value.taker_fee_percent = Some(80); // 0.8% taker fee

    // 0.2% maker fee.
    let eur_id = fixture
        .create_user_issued_asset_with(
            "MYEUR",
            sam_id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            test_price(),
            4,
            20,
            eur_options,
        )
        .unwrap();
    // 0.3% maker fee.
    let usd_id = fixture
        .create_user_issued_asset_with(
            "MYUSD",
            ted_id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            test_price(),
            4,
            30,
            usd_options,
        )
        .unwrap();
    let lpa_id = create_uia(
        &mut fixture,
        "LPATEST",
        sam_id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();

    let core_id = AssetId::default();
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam_id, core(init_amount)).unwrap();
    fixture.fund(ted_id, core(init_amount)).unwrap();
    fixture.issue_uia(sam_id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(ted_id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(sam_id, Asset::new(init_amount, usd_id)).unwrap();
    fixture.issue_uia(ted_id, Asset::new(init_amount, usd_id)).unwrap();

    let mut expected_balance_sam_eur = init_amount;
    let mut expected_balance_sam_usd = init_amount;
    let mut expected_balance_sam_lpa = 0i64;
    let mut expected_balance_ted_eur = init_amount;
    let mut expected_balance_ted_usd = init_amount;
    let mut expected_balance_ted_lpa = 0i64;

    let mut expected_accumulated_fees_eur = 0i64;
    let mut expected_accumulated_fees_usd = 0i64;

    macro_rules! check_balances {
        () => {{
            check_eq!(fixture.get_balance(sam_id, eur_id), expected_balance_sam_eur);
            check_eq!(fixture.get_balance(sam_id, usd_id), expected_balance_sam_usd);
            check_eq!(fixture.get_balance(sam_id, lpa_id), expected_balance_sam_lpa);
            check_eq!(fixture.get_balance(ted_id, eur_id), expected_balance_ted_eur);
            check_eq!(fixture.get_balance(ted_id, usd_id), expected_balance_ted_usd);
            check_eq!(fixture.get_balance(ted_id, lpa_id), expected_balance_ted_lpa);
        }};
    }

    check_balances!();

    let mut expected_pool_balance_a = 0i64;
    let mut expected_pool_balance_b = 0i64;
    let mut expected_lp_supply = 0i64;

    let mut harness = MarketHistoryHarness::start(&mut fixture);

    // Create a liquidity pool.
    let lp_id = create_pool(&mut fixture, sam_id, eur_id, usd_id, lpa_id, 200, 300);
    let missing_pool = LiquidityPoolId::new(lp_id.instance + 1).unwrap();
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.asset_a, eur_id);
        check_eq!(lpo.asset_b, usd_id);
        check_eq!(lpo.share_asset, lpa_id);
        check_eq!(lpo.taker_fee_percent, 200);
        check_eq!(lpo.withdrawal_fee_percent, 300);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);
    check!(fixture.asset(lpa_id).unwrap().is_liquidity_pool_share_asset());
    check_eq!(fixture.asset(lpa_id).unwrap().for_liquidity_pool, Some(lp_id));
    check_balances!();

    // Unable to exchange if the pool is not initialized.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(100, eur_id),
        Asset::new(1, usd_id)
    ));

    // The owner does the initial deposit.
    let result = deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(100, eur_id),
        Asset::new(120, usd_id),
    );
    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(100, eur_id));
    check!(result.paid[1] == Asset::new(120, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(120, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a = 100;
    expected_pool_balance_b = 120;
    expected_lp_supply = 120;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= 100;
    expected_balance_sam_usd -= 120;
    expected_balance_sam_lpa += 120;
    check_balances!();

    // Generates a block.
    harness.generate_block(&mut fixture);

    // Deposits again with 900 EUR and 3000 USD: the pool takes 900 EUR and
    // 1080 USD.
    let result = deposit(
        &mut fixture,
        sam_id,
        lp_id,
        Asset::new(900, eur_id),
        Asset::new(3000, usd_id),
    );
    check_eq!(result.paid.len(), 2usize);
    check!(result.paid[0] == Asset::new(900, eur_id));
    check!(result.paid[1] == Asset::new(1080, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(1080, lpa_id));
    check_eq!(result.fees.len(), 0usize);

    expected_pool_balance_a += 900;
    expected_pool_balance_b += 1080;
    expected_lp_supply += 1080;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);

    expected_balance_sam_eur -= 900;
    expected_balance_sam_usd -= 1080;
    expected_balance_sam_lpa += 1080;
    check_balances!();

    // Unable to exchange if the data is invalid.
    // Non-positive amounts.
    for i in -1i64..=1 {
        for j in -1i64..=1 {
            if i > 0 && j > 0 {
                continue;
            }
            require_throw!(try_exchange(
                &mut fixture,
                ted_id,
                lp_id,
                Asset::new(i, eur_id),
                Asset::new(j, usd_id)
            ));
        }
    }
    // Insufficient balance.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(init_amount + 1, eur_id),
        Asset::new(1, usd_id)
    ));
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(init_amount + 1, usd_id),
        Asset::new(1, eur_id)
    ));
    // Asset id mismatch.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(100, core_id),
        Asset::new(1, usd_id)
    ));
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(100, eur_id),
        Asset::new(1, lpa_id)
    ));
    // Non-existent pool.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        missing_pool,
        Asset::new(100, eur_id),
        Asset::new(1, usd_id)
    ));

    // Trying to buy an amount equal to or more than the pool's balance.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(9000, eur_id),
        Asset::new(1200, usd_id)
    ));
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(9000, usd_id),
        Asset::new(1000, eur_id)
    ));

    // Ted sells 1000 EUR to the pool.
    let mut maker_fee = 2i64; // 1000 * 0.2%, eur
    let mut delta_a = 998i64; // 1000 - 2
    // tmp_delta = 1200 - round_up( 1000 * 1200 / (1000+998) ) = 1200 - 601 = 599
    let mut delta_b = -588i64; // - ( 599 - round_down(599 * 2%) ) = - ( 599 - 11 ) = -588
    let mut pool_taker_fee = 11i64;
    let mut taker_fee = 4i64; // 588 * 0.8%, usd
    let mut ted_receives = 584i64; // 588 - 4

    // Ted fails if he asks for more.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(1000, eur_id),
        Asset::new(585, usd_id)
    ));

    // Set up market blacklists and whitelists.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.insert(core_id);
        auop.new_options.blacklist_markets.insert(eur_id);
        auop.new_options.blacklist_markets.insert(usd_id);
        fixture.trx.operations.push(Operation::AssetUpdate(auop.clone()));

        auop.issuer = fixture.asset(eur_id).unwrap().issuer;
        auop.asset_to_update = eur_id;
        auop.new_options = fixture.asset(eur_id).unwrap().options.clone();
        auop.new_options.whitelist_markets.insert(core_id);
        auop.new_options.blacklist_markets.insert(eur_id);
        auop.new_options.blacklist_markets.insert(usd_id);
        fixture.trx.operations.push(Operation::AssetUpdate(auop));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    // Ted exchanges with the pool (reproduces issue #2350: the
    // white/blacklists were not in effect).
    let result = exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(1000, eur_id),
        Asset::new(584, usd_id),
    );
    check_eq!(result.paid.len(), 1usize);
    check!(result.paid[0] == Asset::new(1000, eur_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(ted_receives, usd_id));
    check_eq!(result.fees.len(), 3usize);
    check!(result.fees[0] == Asset::new(maker_fee, eur_id));
    check!(result.fees[1] == Asset::new(taker_fee, usd_id));
    check!(result.fees[2] == Asset::new(pool_taker_fee, usd_id));

    expected_pool_balance_a += delta_a;
    expected_pool_balance_b += delta_b;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);
    expected_accumulated_fees_eur += maker_fee;
    expected_accumulated_fees_usd += taker_fee;
    check_eq!(accumulated_fees(&fixture, eur_id), expected_accumulated_fees_eur);
    check_eq!(accumulated_fees(&fixture, usd_id), expected_accumulated_fees_usd);
    expected_balance_ted_eur -= 1000;
    expected_balance_ted_usd += ted_receives;
    check_balances!();

    // Ted sells 1000 USD to the pool.
    maker_fee = 3; // 1000 * 0.3%, usd
    delta_b = 997; // 1000 - 3
    // tmp_delta = 1998 - round_up( 1998 * 612 / (612+997) ) = 1998 - 760 = 1238
    delta_a = -1214; // - ( 1238 - round_down(1238 * 2%) ) = - ( 1238 - 24 )
    pool_taker_fee = 24;
    taker_fee = 6; // 1214 * 0.5%, eur
    ted_receives = 1208; // 1214 - 6

    // Ted fails if he asks for more.
    require_throw!(try_exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(1000, usd_id),
        Asset::new(1209, eur_id)
    ));

    let result = exchange(
        &mut fixture,
        ted_id,
        lp_id,
        Asset::new(1000, usd_id),
        Asset::new(600, eur_id),
    );
    check_eq!(result.paid.len(), 1usize);
    check!(result.paid[0] == Asset::new(1000, usd_id));
    check_eq!(result.received.len(), 1usize);
    check!(result.received[0] == Asset::new(ted_receives, eur_id));
    check_eq!(result.fees.len(), 3usize);
    check!(result.fees[0] == Asset::new(maker_fee, usd_id));
    check!(result.fees[1] == Asset::new(taker_fee, eur_id));
    check!(result.fees[2] == Asset::new(pool_taker_fee, eur_id));

    expected_pool_balance_a += delta_a;
    expected_pool_balance_b += delta_b;
    {
        let lpo = pool(&fixture, lp_id);
        check_eq!(lpo.balance_a, expected_pool_balance_a);
        check_eq!(lpo.balance_b, expected_pool_balance_b);
        check_eq!(lpo.virtual_value, virtual_value(expected_pool_balance_a, expected_pool_balance_b));
    }
    check_eq!(lp_supply(&fixture, lpa_id), expected_lp_supply);
    expected_accumulated_fees_eur += taker_fee;
    expected_accumulated_fees_usd += maker_fee;
    check_eq!(accumulated_fees(&fixture, eur_id), expected_accumulated_fees_eur);
    check_eq!(accumulated_fees(&fixture, usd_id), expected_accumulated_fees_usd);
    expected_balance_ted_eur += ted_receives;
    expected_balance_ted_usd -= 1000;
    check_balances!();

    // Withdraw.
    let _result = withdraw(&mut fixture, sam_id, lp_id, Asset::new(1000, lpa_id));

    // Generates a block.
    harness.generate_block(&mut fixture);
    check_eq!(accumulated_fees(&fixture, eur_id), expected_accumulated_fees_eur);

    {
        let ticker = ticker_of(&fixture, lp_id);
        check_eq!(ticker._24h_exchange_a2b_count, 1u32);
        check_eq!(ticker.total_exchange_a2b_count, 1u64);
        check_eq!(ticker._24h_exchange_b2a_count, 1u32);
        check_eq!(ticker.total_exchange_b2a_count, 1u64);
        check_eq!(ticker._24h_deposit_count, 2u32);
        check_eq!(ticker._24h_deposit_amount_a.value(), 1000u128);
        check_eq!(ticker._24h_deposit_amount_b.value(), 1200u128);
        check_eq!(ticker._24h_deposit_share_amount.value(), 1200u128);
        check_eq!(ticker.total_deposit_count, 2u64);
        check_eq!(ticker.total_deposit_amount_a.value(), 1000u128);
        check_eq!(ticker.total_deposit_amount_b.value(), 1200u128);
        check_eq!(ticker.total_deposit_share_amount.value(), 1200u128);
        check_eq!(ticker._24h_withdrawal_count, 1u32);
        check_eq!(ticker.total_withdrawal_count, 1u64);
    }

    // Check the database API.
    {
        let mut app_fixture = AppFixture::with_fixture(fixture);
        app_fixture.with_app(|app| {
            app.set_market_history_source(std::rc::Rc::new(
                plugin_market_history::market_history_source::MarketHistorySourceImpl::new(
                    app.clone(),
                ),
            ));
            let mut opt = app.get_options();
            opt.has_market_history_plugin = true;
            let db_api = DatabaseApi::with_options(app, opt);

            // Get the pool without statistics.
            let pools = db_api.get_liquidity_pools(&[lp_id], None, None).unwrap();
            check_eq!(pools.len(), 1usize);
            check!(pools[0].is_some());
            check!(pools[0].as_ref().unwrap().statistics.is_none());

            // With statistics, as the C++ asks.
            let pools = db_api.get_liquidity_pools(&[lp_id], None, Some(true)).unwrap();
            check_eq!(pools.len(), 1usize);
            check!(pools[0].as_ref().unwrap().statistics.is_some());
        });
        fixture = app_fixture.fixture;
    }

    let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 2 * 86400);
    harness.generate_until(&mut fixture, target);

    {
        let ticker = ticker_of(&fixture, lp_id);
        check_eq!(ticker._24h_exchange_a2b_count, 0u32);
        check_eq!(ticker.total_exchange_a2b_count, 1u64);
        check_eq!(ticker._24h_exchange_b2a_count, 0u32);
        check_eq!(ticker.total_exchange_b2a_count, 1u64);
        check_eq!(ticker._24h_deposit_count, 0u32);
        check_eq!(ticker._24h_deposit_amount_a.value(), 0u128);
        check_eq!(ticker._24h_deposit_amount_b.value(), 0u128);
        check_eq!(ticker._24h_deposit_share_amount.value(), 0u128);
        check_eq!(ticker.total_deposit_count, 2u64);
        check_eq!(ticker.total_deposit_amount_a.value(), 1000u128);
        check_eq!(ticker.total_deposit_amount_b.value(), 1200u128);
        check_eq!(ticker.total_deposit_share_amount.value(), 1200u128);
        check_eq!(ticker._24h_withdrawal_count, 0u32);
        check_eq!(ticker.total_withdrawal_count, 1u64);
    }

    // Check the history API through the plugin's index, mirroring the C++
    // query; app-core's HistoryApi delegates to the same MarketHistorySource
    // plugin query but the fixture does not wire the plugin source here.
    let head_time = fixture.head_block_time();

    // All histories: 1 create, 2 deposit, 3 deposit, 4 exchange, 5 exchange,
    // 6 withdrawal. The 1st block: {1, 2}; the 2nd block: {3, 4, 5, 6}.
    let histories = lp_history(&fixture, lp_id, None, None, None, None);
    check_eq!(histories.len(), 6usize);

    // limit = 3.
    let histories = lp_history(&fixture, lp_id, None, None, Some(3), None);
    check_eq!(histories.len(), 3usize);

    // Only deposits.
    let histories = lp_history(&fixture, lp_id, None, None, None, Some(61));
    check_eq!(histories.len(), 2usize);
    let second_time = histories[0].time;
    let first_time = histories[1].time;
    let late_time = TimePointSec::new(second_time.sec_since_epoch() + 1);
    let early_time = TimePointSec::new(first_time.sec_since_epoch() - 1);
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), None, None, Some(61)).len(), 2usize);
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), None, Some(1), Some(61)).len(), 1usize);
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), Some(first_time), None, Some(61)).len(), 1usize);
    check_eq!(lp_history(&fixture, lp_id, Some(first_time), None, None, Some(61)).len(), 1usize);
    check_eq!(lp_history(&fixture, lp_id, None, Some(first_time), None, Some(61)).len(), 1usize);
    check_eq!(lp_history(&fixture, lp_id, None, Some(early_time), None, Some(61)).len(), 2usize);
    check_eq!(lp_history(&fixture, lp_id, None, Some(early_time), Some(1), Some(61)).len(), 1usize);
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), Some(early_time), Some(5), Some(61)).len(), 2usize);
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), Some(early_time), Some(1), Some(61)).len(), 1usize);

    // Time is fine.
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), Some(first_time), None, None).len(), 4usize);
    check_eq!(lp_history(&fixture, lp_id, None, Some(first_time), None, None).len(), 4usize);
    check_eq!(lp_history(&fixture, lp_id, Some(first_time), Some(early_time), None, None).len(), 2usize);
    check_eq!(lp_history(&fixture, lp_id, None, Some(early_time), None, None).len(), 6usize);

    // Time too early.
    check_eq!(
        lp_history(&fixture, lp_id, Some(TimePointSec::new(head_time.sec_since_epoch() - 3 * 86400)), None, None, None).len(),
        0usize
    );

    // Time too late.
    check_eq!(
        lp_history(&fixture, lp_id, Some(head_time), Some(TimePointSec::new(head_time.sec_since_epoch() - 86400)), None, None).len(),
        0usize
    );

    // Stop and start are the same, or stop is later than start.
    check_eq!(lp_history(&fixture, lp_id, Some(second_time), Some(second_time), None, None).len(), 0usize);
    check_eq!(lp_history(&fixture, lp_id, Some(first_time), Some(second_time), Some(10), None).len(), 0usize);
    check_eq!(lp_history(&fixture, lp_id, Some(first_time), Some(late_time), Some(10), None).len(), 0usize);

    // Time is fine, only exchanges.
    check_eq!(
        lp_history(&fixture, lp_id, None, Some(TimePointSec::new(head_time.sec_since_epoch() - 3 * 86400)), None, Some(63)).len(),
        2usize
    );

    // By sequence: start = 2, limit = 3, result sequence == {2,1}.
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(2), None, Some(3), None).len(), 2usize);
    // start = 2, limit = 1, result sequence == {2}.
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(2), None, Some(1), None).len(), 1usize);
    // start = 2, limit = 50, stop = the 2nd block time or later, result == {}.
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(2), Some(second_time), Some(50), None).len(), 0usize);
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(2), Some(late_time), Some(50), None).len(), 0usize);
    // start = 1, limit = 10, stop = the 1st block time, result == {}.
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(1), Some(first_time), Some(10), None).len(), 0usize);
    // start = 4, default limit, stop = the 1st block time, result == {4,3}.
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(4), Some(first_time), None, None).len(), 2usize);
    // start = 4, default limit, exchange only, result == {4}.
    check_eq!(
        lp_history_by_sequence(&fixture, lp_id, Some(4), Some(TimePointSec::new(head_time.sec_since_epoch() - 3 * 86400)), None, Some(63)).len(),
        1usize
    );
    // start = 4, default limit, stop = the 2nd block time or later, exchange
    // only, result == {}.
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(4), Some(second_time), None, Some(63)).len(), 0usize);
    check_eq!(lp_history_by_sequence(&fixture, lp_id, Some(4), Some(late_time), None, Some(63)).len(), 0usize);

    // Proceed to the hard fork that added the white/blacklist checks for
    // issue #2350.
    advance(&mut fixture, hardfork_core_2350_time());

    // Ted now fails to exchange due to the white/blacklists.
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id)));
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id)));

    // Remove the market blacklists and whitelists.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.clear();
        auop.new_options.blacklist_markets.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(auop.clone()));

        auop.issuer = fixture.asset(eur_id).unwrap().issuer;
        auop.asset_to_update = eur_id;
        auop.new_options = fixture.asset(eur_id).unwrap().options.clone();
        auop.new_options.whitelist_markets.clear();
        auop.new_options.blacklist_markets.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(auop));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));

    // Set up a whitelist without EUR for USD.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.insert(core_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Now unable to exchange.
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id)));
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id)));

    // Add the USD:EUR market to the whitelist of USD.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.insert(eur_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));

    // Set up a blacklist without EUR for USD.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.blacklist_markets.insert(usd_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));

    // Add EUR to the blacklist of USD.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.clear();
        auop.new_options.blacklist_markets.insert(eur_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Now unable to exchange.
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id)));
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id)));

    // Remove the USD:EUR market from the blacklist of USD.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(usd_id).unwrap().issuer,
            asset_to_update: usd_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.blacklist_markets.remove(&eur_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));

    // Set up a whitelist without USD for EUR.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(eur_id).unwrap().issuer,
            asset_to_update: eur_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.insert(core_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Now unable to exchange.
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id)));
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id)));

    // Add the USD:EUR market to the whitelist of EUR.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(eur_id).unwrap().issuer,
            asset_to_update: eur_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.insert(usd_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));

    // Set up a blacklist without USD for EUR.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(eur_id).unwrap().issuer,
            asset_to_update: eur_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.blacklist_markets.insert(eur_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));

    // Add EUR:USD to the blacklist of EUR.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(eur_id).unwrap().issuer,
            asset_to_update: eur_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.whitelist_markets.clear();
        auop.new_options.blacklist_markets.insert(usd_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Now unable to exchange.
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id)));
    require_throw!(try_exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id)));

    // Remove the USD:EUR market from the blacklist of EUR.
    {
        fixture.trx_clear();
        let mut auop = AssetUpdateOperation {
            issuer: fixture.asset(eur_id).unwrap().issuer,
            asset_to_update: eur_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        auop.new_options.blacklist_markets.remove(&usd_id);
        fixture.push_operation_void(Operation::AssetUpdate(auop)).unwrap();
    }
    // Able to exchange.
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, eur_id), Asset::new(1, usd_id));
    exchange(&mut fixture, ted_id, lp_id, Asset::new(1000, usd_id), Asset::new(1, eur_id));
}

/// `liquidity_pool_tests/liquidity_pool_apis_test`.
///
/// The C++ asks some calls for statistics (`with_statistics = true`).
/// `app-core`'s `extend_liquidity_pool` still answers `NotImplemented` for
/// them (the `market_history` ticker it needs is ported, but the API is not),
/// so those calls assert the error and repeat the call without statistics to
/// keep the id and pagination checks; the ticker contents themselves are
/// checked in [`liquidity_pool_exchange_test`].
#[test]
fn liquidity_pool_apis_test() {
    let mut fixture = fixture_for("liquidity_pool_apis_test", "liquidity_pool_tests");
    advance(&mut fixture, hardfork_liquidity_pool_time());

    actors!(fixture, sam, ted);
    let sam_id = sam.id;
    let ted_id = ted.id;

    let sam_eur = create_uia(&mut fixture, "SAMEUR", sam_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let sam_usd = create_uia(&mut fixture, "SAMUSD", sam_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let sam_lp1 = create_uia(&mut fixture, "SAMLP1", sam_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let sam_lp2 = create_uia(&mut fixture, "SAMLP2", sam_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let ted_eur = create_uia(&mut fixture, "TEDEUR", ted_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let ted_usd = create_uia(&mut fixture, "TEDUSD", ted_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let ted_lp1 = create_uia(&mut fixture, "TEDLP1", ted_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let ted_lp2 = create_uia(&mut fixture, "TEDLP2", ted_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let ted_lp3 = create_uia(&mut fixture, "TEDLP3", ted_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();

    let mut harness = MarketHistoryHarness::start(&mut fixture);

    // Create liquidity pools.
    let sam_lpo1 = create_pool(&mut fixture, sam_id, sam_eur, sam_usd, sam_lp1, 100, 310);
    let sam_lpo2 = create_pool(&mut fixture, sam_id, sam_usd, ted_usd, sam_lp2, 200, 320);
    let ted_lpo1 = create_pool(&mut fixture, ted_id, sam_usd, ted_usd, ted_lp1, 300, 330);
    let ted_lpo2 = create_pool(&mut fixture, ted_id, sam_usd, ted_eur, ted_lp2, 400, 340);
    let ted_lpo3 = create_pool(&mut fixture, ted_id, ted_eur, ted_usd, ted_lp3, 500, 350);
    harness.generate_block(&mut fixture);

    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        app.set_market_history_source(std::rc::Rc::new(
            plugin_market_history::market_history_source::MarketHistorySourceImpl::new(
                app.clone(),
            ),
        ));
        let mut opt = app.get_options();
        opt.has_market_history_plugin = true;
        let db_api = DatabaseApi::with_options(app, opt);

        // List all pools.
        let pools = db_api.list_liquidity_pools(None, None, None).unwrap();
        check_eq!(pools.len(), 5usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo1.to_object_id());
        check_eq!(pools[4].pool.base.id, ted_lpo3.to_object_id());

        // Pagination.
        let pools = db_api
            .list_liquidity_pools(Some(5), Some(sam_lpo2), None)
            .unwrap();
        check_eq!(pools.len(), 4usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[3].pool.base.id, ted_lpo3.to_object_id());

        // With statistics.
        let pools = db_api
            .list_liquidity_pools(Some(2), Some(sam_lpo2), Some(true))
            .unwrap();
        check_eq!(pools.len(), 2usize);
        check!(pools[0].statistics.is_some());
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[1].pool.base.id, ted_lpo1.to_object_id());

        // get_liquidity_pools_by_asset_a.
        let pools = db_api.get_liquidity_pools_by_asset_a("SAMUSD", None, None, None).unwrap();
        check_eq!(pools.len(), 3usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[2].pool.base.id, ted_lpo2.to_object_id());

        // Pagination and with statistics.
        let pools = db_api
            .get_liquidity_pools_by_asset_a("SAMUSD", Some(2), Some(ted_lpo2), Some(true))
            .unwrap();
        check_eq!(pools.len(), 1usize);
        check!(pools[0].statistics.is_some());
        check_eq!(pools[0].pool.base.id, ted_lpo2.to_object_id());
        let pools = db_api
            .get_liquidity_pools_by_asset_a("SAMUSD", Some(2), Some(ted_lpo2), None)
            .unwrap();
        check_eq!(pools.len(), 1usize);
        check_eq!(pools[0].pool.base.id, ted_lpo2.to_object_id());

        // get_liquidity_pools_by_asset_b.
        let pools = db_api.get_liquidity_pools_by_asset_b("TEDUSD", None, None, None).unwrap();
        check_eq!(pools.len(), 3usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[2].pool.base.id, ted_lpo3.to_object_id());

        // Pagination and with statistics.
        let pools = db_api
            .get_liquidity_pools_by_asset_b("TEDUSD", Some(2), Some(sam_lpo1), Some(true))
            .unwrap();
        check_eq!(pools.len(), 2usize);
        check!(pools[0].statistics.is_some());
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[1].pool.base.id, ted_lpo1.to_object_id());
        let pools = db_api
            .get_liquidity_pools_by_asset_b("TEDUSD", Some(2), Some(sam_lpo1), None)
            .unwrap();
        check_eq!(pools.len(), 2usize);
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[1].pool.base.id, ted_lpo1.to_object_id());

        // get_liquidity_pools_by_one_asset.
        let pools = db_api.get_liquidity_pools_by_one_asset("SAMUSD", None, None, None).unwrap();
        check_eq!(pools.len(), 4usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo1.to_object_id());
        check_eq!(pools[3].pool.base.id, ted_lpo2.to_object_id());

        // Pagination and with statistics.
        let pools = db_api
            .get_liquidity_pools_by_one_asset(
                "SAMUSD",
                Some(3),
                Some(LiquidityPoolId::default()),
                Some(true),
            )
            .unwrap();
        check_eq!(pools.len(), 3usize);
        check!(pools[0].statistics.is_some());
        check_eq!(pools[0].pool.base.id, sam_lpo1.to_object_id());
        check_eq!(pools[2].pool.base.id, ted_lpo1.to_object_id());
        let pools = db_api
            .get_liquidity_pools_by_one_asset(
                "SAMUSD",
                Some(3),
                Some(LiquidityPoolId::default()),
                None,
            )
            .unwrap();
        check_eq!(pools.len(), 3usize);
        check_eq!(pools[0].pool.base.id, sam_lpo1.to_object_id());
        check_eq!(pools[2].pool.base.id, ted_lpo1.to_object_id());

        // get_liquidity_pools_by_both_assets.
        let pools = db_api
            .get_liquidity_pools_by_both_assets("SAMUSD", "TEDUSD", None, None, None)
            .unwrap();
        check_eq!(pools.len(), 2usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo2.to_object_id());
        check_eq!(pools[1].pool.base.id, ted_lpo1.to_object_id());

        // Pagination and with statistics.
        let pools = db_api
            .get_liquidity_pools_by_both_assets(
                "SAMUSD",
                "TEDUSD",
                Some(3),
                Some(ted_lpo2),
                Some(true),
            )
            .unwrap();
        check_eq!(pools.len(), 0usize);
        let pools = db_api
            .get_liquidity_pools_by_both_assets(
                "SAMUSD",
                "TEDUSD",
                Some(3),
                Some(ted_lpo2),
                None,
            )
            .unwrap();
        check_eq!(pools.len(), 0usize);

        // get_liquidity_pools_by_share_asset.
        let symbols = ["SAMLP1".to_string(), "SAMEUR".to_string()];
        let opools = db_api
            .get_liquidity_pools_by_share_asset(&symbols, Some(true), None)
            .unwrap();
        check_eq!(opools.len(), 2usize);
        check!(opools[0].is_some());
        check_eq!(
            opools[0].as_ref().unwrap().pool.base.id,
            sam_lpo1.to_object_id()
        );
        check!(opools[1].is_none());
        // With statistics.
        let opools = db_api
            .get_liquidity_pools_by_share_asset(&symbols, Some(true), Some(true))
            .unwrap();
        check_eq!(opools.len(), 2usize);
        check!(opools[0].as_ref().unwrap().statistics.is_some());
        check_eq!(
            opools[0].as_ref().unwrap().pool.base.id,
            sam_lpo1.to_object_id()
        );
        check!(opools[1].is_none());

        // get_liquidity_pools_by_owner.
        let pools = db_api.get_liquidity_pools_by_owner("sam", None, None, None).unwrap();
        check_eq!(pools.len(), 2usize);
        check!(pools[0].statistics.is_none());
        check_eq!(pools[0].pool.base.id, sam_lpo1.to_object_id());
        check_eq!(pools[1].pool.base.id, sam_lpo2.to_object_id());

        // Pagination and with statistics.
        let pools = db_api
            .get_liquidity_pools_by_owner("ted", Some(5), Some(ted_lp2), Some(true))
            .unwrap();
        check_eq!(pools.len(), 2usize);
        check!(pools[0].statistics.is_some());
        check_eq!(pools[0].pool.base.id, ted_lpo2.to_object_id());
        check_eq!(pools[1].pool.base.id, ted_lpo3.to_object_id());
        let pools = db_api
            .get_liquidity_pools_by_owner("ted", Some(5), Some(ted_lp2), None)
            .unwrap();
        check_eq!(pools.len(), 2usize);
        check_eq!(pools[0].pool.base.id, ted_lpo2.to_object_id());
        check_eq!(pools[1].pool.base.id, ted_lpo3.to_object_id());
    });
}
