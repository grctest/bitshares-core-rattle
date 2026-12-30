//! Port of `tests/tests/samet_fund_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( samet_fund_tests,
//! database_fixture )`. The C++ fixture helpers `create_samet_fund`,
//! `borrow_from_samet_fund` and friends are local functions here, built on
//! [`DatabaseFixture::push_operation`]; a fund reference stays an id and the
//! object is read back with `db.get` after each change.
//!
//! `samet_fund_account_history_test` reads the account-history index, with the
//! `account_history` plugin started on the fixture's application and fed each
//! block after it is applied (chain-core keeps a block's operations for an
//! embedder that dispatches the signal afterwards).
//!
//! The account-history checks here query the index with the C++ bounds (and
//! app-core's `HistoryApi::get_relative_account_history` implements the same
//! `upper_bound`/`lower_bound` inclusive range).
//!
//! Where the C++ calls `is_authorized_to_execute(db)`, the port checks the
//! account-authority part (every required active approval is available) and
//! the proposal's `fail_reason`; generic custom-authority execution is covered
//! by the custom-authority tests.

use app_core::config_util::OptionsMap;
use app_core::database_api::DatabaseApi;
use app_core::plugin::AbstractPlugin;
use chain_core::database::ChainError;
use chain_core::defi::SametFundObject;
use chain_core::hardfork::{hardfork_core_2262_time, hardfork_core_2351_time};
use chain_core::prelude::AbstractObject;
use chain_core::proposal::ProposalObject;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL, object_id_from_result};
use parity_vectors::{actors, check, check_eq, require_throw};
use plugin_account_history::plugin::AccountHistoryPlugin;
use protocol::asset::asset::Asset;
use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
use protocol::core::base::{OperationResult, TimePointSec};
use protocol::core::operations::Operation;
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::ops::samet_fund::{
    SametFundBorrowOperation, SametFundCreateOperation, SametFundDeleteOperation,
    SametFundRepayOperation, SametFundUpdateOperation,
};
use protocol::types::ids::{AccountId, AssetId, SametFundId};

use crate::helpers::{AppFixture, create_uia, propose, try_propose};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn fund(fixture: &DatabaseFixture, id: SametFundId) -> SametFundObject {
    fixture
        .db
        .get::<SametFundObject>(id.to_object_id())
        .unwrap()
        .clone()
}

fn make_create_op(owner: AccountId, asset: AssetId, balance: i64, fee_rate: u32) -> SametFundCreateOperation {
    SametFundCreateOperation {
        owner_account: owner,
        asset_type: asset,
        balance: fc_base::safe::Safe::new(balance),
        fee_rate,
        ..SametFundCreateOperation::default()
    }
}

fn make_delete_op(owner: AccountId, fund_id: SametFundId) -> SametFundDeleteOperation {
    SametFundDeleteOperation {
        owner_account: owner,
        fund_id,
        ..SametFundDeleteOperation::default()
    }
}

fn make_update_op(
    owner: AccountId,
    fund_id: SametFundId,
    delta_amount: Option<Asset>,
    new_fee_rate: Option<u32>,
) -> SametFundUpdateOperation {
    SametFundUpdateOperation {
        owner_account: owner,
        fund_id,
        delta_amount,
        new_fee_rate,
        ..SametFundUpdateOperation::default()
    }
}

fn make_borrow_op(account: AccountId, fund_id: SametFundId, amount: Asset) -> SametFundBorrowOperation {
    SametFundBorrowOperation {
        borrower: account,
        fund_id,
        borrow_amount: amount,
        ..SametFundBorrowOperation::default()
    }
}

fn make_repay_op(
    account: AccountId,
    fund_id: SametFundId,
    repay_amount: Asset,
    fund_fee: Asset,
) -> SametFundRepayOperation {
    SametFundRepayOperation {
        account,
        fund_id,
        repay_amount,
        fund_fee,
        ..SametFundRepayOperation::default()
    }
}

fn try_create_fund(
    fixture: &mut DatabaseFixture,
    owner: AccountId,
    asset: AssetId,
    balance: i64,
    fee_rate: u32,
) -> Result<SametFundId, ChainError> {
    let op = make_create_op(owner, asset, balance, fee_rate);
    let id = fixture.push_operation_object(Operation::SametFundCreate(op))?;
    SametFundId::from_object_id(id).map_err(|error| ChainError::Chain(error.to_string()))
}

fn create_fund(
    fixture: &mut DatabaseFixture,
    owner: AccountId,
    asset: AssetId,
    balance: i64,
    fee_rate: u32,
) -> SametFundId {
    try_create_fund(fixture, owner, asset, balance, fee_rate).unwrap()
}

fn try_delete_fund(
    fixture: &mut DatabaseFixture,
    owner: AccountId,
    fund_id: SametFundId,
) -> Result<Asset, ChainError> {
    match fixture.push_operation(Operation::SametFundDelete(make_delete_op(owner, fund_id)))? {
        OperationResult::Asset(released) => Ok(released),
        other => Err(ChainError::Chain(format!(
            "samet fund delete returned {other:?}"
        ))),
    }
}

fn delete_fund(fixture: &mut DatabaseFixture, owner: AccountId, fund_id: SametFundId) -> Asset {
    try_delete_fund(fixture, owner, fund_id).unwrap()
}

fn try_update_fund(
    fixture: &mut DatabaseFixture,
    owner: AccountId,
    fund_id: SametFundId,
    delta_amount: Option<Asset>,
    new_fee_rate: Option<u32>,
) -> Result<(), ChainError> {
    fixture.push_operation_void(Operation::SametFundUpdate(make_update_op(
        owner,
        fund_id,
        delta_amount,
        new_fee_rate,
    )))
}

fn update_fund(
    fixture: &mut DatabaseFixture,
    owner: AccountId,
    fund_id: SametFundId,
    delta_amount: Option<Asset>,
    new_fee_rate: Option<u32>,
) {
    try_update_fund(fixture, owner, fund_id, delta_amount, new_fee_rate).unwrap()
}

fn try_borrow(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    fund_id: SametFundId,
    amount: Asset,
) -> Result<(), ChainError> {
    fixture.push_operation_void(Operation::SametFundBorrow(make_borrow_op(
        account, fund_id, amount,
    )))
}

fn try_repay(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    fund_id: SametFundId,
    repay_amount: Asset,
    fund_fee: Asset,
) -> Result<(), ChainError> {
    fixture.push_operation_void(Operation::SametFundRepay(make_repay_op(
        account,
        fund_id,
        repay_amount,
        fund_fee,
    )))
}

fn advance(fixture: &mut DatabaseFixture, timestamp: TimePointSec) {
    fixture.generate_blocks_until(timestamp, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
}

/// Start the account-history plugin on the fixture's application.
fn start_account_history(fixture: &mut DatabaseFixture) -> app_core::application::Application {
    let app = app_core::application::Application::new();
    app.add_available_plugin(Box::new(AccountHistoryPlugin::new(&app)));
    app.enable_plugin("account_history").unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app
}

/// Feed one applied block to the account-history plugin.
fn apply_block_to_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
    block: &protocol::core::block::SignedBlock,
) {
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        app.with_chain_database_mut(|db| {
            let hist = db.get_last_applied_operations().to_vec();
            plugin
                .update_account_histories_with(db, block, &hist)
                .unwrap();
        })
        .expect("the application owns a database handle");
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
}

/// `generate_block()` followed by the plugin's applied-block processing.
fn generate_block_with_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
) {
    let block = fixture.generate_block();
    apply_block_to_history(fixture, app, &block);
}

/// `samet_fund_tests/samet_fund_hardfork_time_test`.
#[test]
fn samet_fund_hardfork_time_test() {
    let mut fixture = fixture_for("samet_fund_hardfork_time_test", "samet_fund_tests");
    advance(&mut fixture, hardfork_core_2262_time());
    fixture.generate_block();

    actors!(fixture, sam);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();

    // Before the hard fork, unable to create a fund or transact against one,
    // or do any of them with proposals.
    require_throw!(try_create_fund(&mut fixture, sam.id, core_id, 10000, 100));

    let tmp_sf_id = SametFundId::default();
    require_throw!(try_delete_fund(&mut fixture, sam.id, tmp_sf_id));
    require_throw!(try_update_fund(
        &mut fixture,
        sam.id,
        tmp_sf_id,
        Some(core(100)),
        Some(200)
    ));
    require_throw!(try_borrow(&mut fixture, sam.id, tmp_sf_id, core(100)));
    require_throw!(try_repay(
        &mut fixture,
        sam.id,
        tmp_sf_id,
        core(100),
        core(100)
    ));

    require_throw!(try_propose(
        &mut fixture,
        Operation::SametFundCreate(make_create_op(sam.id, core_id, 10000, 100)),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::SametFundDelete(make_delete_op(sam.id, tmp_sf_id)),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::SametFundUpdate(make_update_op(sam.id, tmp_sf_id, Some(core(100)), Some(200))),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::SametFundBorrow(make_borrow_op(sam.id, tmp_sf_id, core(100))),
        sam.id
    ));
    require_throw!(try_propose(
        &mut fixture,
        Operation::SametFundRepay(make_repay_op(sam.id, tmp_sf_id, core(100), core(100))),
        sam.id
    ));
}

/// The whitelist setup shared by the fund cases: `EUR` is whitelisted and Sam
/// manages the list and is on it.
fn setup_whitelist(fixture: &mut DatabaseFixture, sam: AccountId, eur: AssetId) {
    let mut uop = protocol::asset::asset_ops::AssetUpdateOperation {
        asset_to_update: eur,
        issuer: sam,
        new_options: fixture.asset(eur).unwrap().options.clone(),
        ..protocol::asset::asset_ops::AssetUpdateOperation::default()
    };
    uop.new_options.whitelist_authorities.insert(sam);
    fixture.push_operation_void(Operation::AssetUpdate(uop)).unwrap();

    // Upgrade Sam so that he can manage the whitelist.
    fixture.upgrade_to_lifetime_member(sam).unwrap();

    // Add Sam to the whitelist, but not others.
    let wop = AccountWhitelistOperation {
        authorizing_account: sam,
        account_to_list: sam,
        new_listing: AccountListing::WhiteListed as u8,
        ..AccountWhitelistOperation::default()
    };
    fixture.push_operation_void(Operation::AccountWhitelist(wop)).unwrap();
}

/// `samet_fund_tests/samet_fund_crud_and_proposal_test`.
#[test]
fn samet_fund_crud_and_proposal_test() {
    let mut fixture = fixture_for("samet_fund_crud_and_proposal_test", "samet_fund_tests");
    advance(&mut fixture, hardfork_core_2351_time());

    actors!(fixture, sam, ted, por);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(ted.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd_id = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, usd_id)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd_id)).unwrap();

    let eur_id = create_uia(
        &mut fixture,
        "MYEUR",
        sam.id,
        protocol::types::permissions::IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, eur_id)).unwrap();
    setup_whitelist(&mut fixture, sam.id, eur_id);

    let no_asset_id = AssetId::new(100).unwrap();
    check!(fixture
        .db
        .find::<chain_core::asset::AssetObject>(no_asset_id.to_object_id())
        .unwrap()
        .is_none());

    // Able to propose.
    {
        let tmp_sf_id = SametFundId::default();
        propose(
            &mut fixture,
            Operation::SametFundCreate(make_create_op(sam.id, core_id, 10000, 100)),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::SametFundDelete(make_delete_op(sam.id, tmp_sf_id)),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::SametFundUpdate(make_update_op(sam.id, tmp_sf_id, Some(core(100)), Some(200))),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::SametFundBorrow(make_borrow_op(sam.id, tmp_sf_id, core(100))),
            sam.id,
        );
        propose(
            &mut fixture,
            Operation::SametFundRepay(make_repay_op(sam.id, tmp_sf_id, core(100), core(100))),
            sam.id,
        );
    }

    let mut expected_balance_sam_core = init_amount;
    let mut expected_balance_sam_usd = init_amount;
    let mut expected_balance_sam_eur = init_amount;
    let mut expected_balance_ted_core = init_amount;
    let mut expected_balance_ted_usd = init_amount;
    let mut expected_balance_ted_eur = init_amount;

    macro_rules! check_balances {
        () => {{
            check_eq!(fixture.get_balance(sam.id, core_id), expected_balance_sam_core);
            check_eq!(fixture.get_balance(sam.id, usd_id), expected_balance_sam_usd);
            check_eq!(fixture.get_balance(sam.id, eur_id), expected_balance_sam_eur);
            check_eq!(fixture.get_balance(ted.id, core_id), expected_balance_ted_core);
            check_eq!(fixture.get_balance(ted.id, usd_id), expected_balance_ted_usd);
            check_eq!(fixture.get_balance(ted.id, eur_id), expected_balance_ted_eur);
        }};
    }

    check_balances!();

    // Able to create funds with valid data.
    let sf1_id = create_fund(&mut fixture, sam.id, core_id, 10000, 100);
    {
        let sfo1 = fund(&fixture, sf1_id);
        check_eq!(sfo1.owner_account, sam.id);
        check_eq!(sfo1.asset_type, core_id);
        check_eq!(sfo1.balance, 10000);
        check_eq!(sfo1.fee_rate, 100u32);
        check_eq!(sfo1.unpaid_amount, 0);
    }
    expected_balance_sam_core -= 10000;
    check_balances!();

    let sf2_id = create_fund(&mut fixture, ted.id, usd_id, 1, 10000000);
    {
        let sfo2 = fund(&fixture, sf2_id);
        check_eq!(sfo2.owner_account, ted.id);
        check_eq!(sfo2.asset_type, usd_id);
        check_eq!(sfo2.balance, 1);
        check_eq!(sfo2.fee_rate, 10000000u32);
        check_eq!(sfo2.unpaid_amount, 0);
    }
    expected_balance_ted_usd -= 1;
    check_balances!();

    // Sam is whitelisted.
    let sf3_id = create_fund(&mut fixture, sam.id, eur_id, 10, 1);
    {
        let sfo3 = fund(&fixture, sf3_id);
        check_eq!(sfo3.owner_account, sam.id);
        check_eq!(sfo3.asset_type, eur_id);
        check_eq!(sfo3.balance, 10);
        check_eq!(sfo3.fee_rate, 1u32);
        check_eq!(sfo3.unpaid_amount, 0);
    }
    expected_balance_sam_eur -= 10;
    check_balances!();

    // Unable to create a fund with invalid data.
    require_throw!(try_create_fund(&mut fixture, sam.id, core_id, -1, 100));
    require_throw!(try_create_fund(&mut fixture, ted.id, usd_id, 0, 10000000));
    // Insufficient account balance.
    require_throw!(try_create_fund(&mut fixture, por.id, usd_id, 1, 100));
    // Nonexistent asset type.
    require_throw!(try_create_fund(&mut fixture, sam.id, no_asset_id, 1, 100));
    // Account is not whitelisted.
    require_throw!(try_create_fund(&mut fixture, ted.id, eur_id, 10, 1));

    check_balances!();

    // Unable to update a fund with invalid data.
    // Changes nothing.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, None, None));
    // Zero delta.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, Some(core(0)), Some(10)));
    // Specified new fee rate but no change.
    let sf1_fee_rate = fund(&fixture, sf1_id).fee_rate;
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, Some(core(1)), Some(sf1_fee_rate)));
    // Fund owner mismatch.
    require_throw!(try_update_fund(&mut fixture, ted.id, sf1_id, Some(core(1)), None));
    // Asset type mismatch.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, Some(Asset::new(1, usd_id)), None));
    // Trying to withdraw too much.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, Some(core(-10000)), None));
    // Insufficient account balance.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, Some(core(init_amount)), None));

    check_balances!();

    // Able to update a fund with valid data.
    // Only deposit.
    update_fund(&mut fixture, sam.id, sf1_id, Some(core(1)), None);
    {
        let sfo1 = fund(&fixture, sf1_id);
        check_eq!(sfo1.owner_account, sam.id);
        check_eq!(sfo1.asset_type, core_id);
        check_eq!(sfo1.balance, 10001);
        check_eq!(sfo1.fee_rate, 100u32);
        check_eq!(sfo1.unpaid_amount, 0);
    }
    expected_balance_sam_core -= 1;
    check_balances!();

    // Only update the fee rate.
    update_fund(&mut fixture, sam.id, sf1_id, None, Some(101));
    {
        let sfo1 = fund(&fixture, sf1_id);
        check_eq!(sfo1.owner_account, sam.id);
        check_eq!(sfo1.asset_type, core_id);
        check_eq!(sfo1.balance, 10001);
        check_eq!(sfo1.fee_rate, 101u32);
        check_eq!(sfo1.unpaid_amount, 0);
    }
    check_balances!();

    // Withdraw and update the fee rate.
    update_fund(&mut fixture, sam.id, sf1_id, Some(core(-9999)), Some(10));
    {
        let sfo1 = fund(&fixture, sf1_id);
        check_eq!(sfo1.owner_account, sam.id);
        check_eq!(sfo1.asset_type, core_id);
        check_eq!(sfo1.balance, 2);
        check_eq!(sfo1.fee_rate, 10u32);
        check_eq!(sfo1.unpaid_amount, 0);
    }
    expected_balance_sam_core += 9999;
    check_balances!();

    // Sam is able to delete his own fund.
    let released = delete_fund(&mut fixture, sam.id, sf1_id);
    check!(fixture.db.find::<SametFundObject>(sf1_id.to_object_id()).unwrap().is_none());
    check!(fixture.db.find::<SametFundObject>(sf2_id.to_object_id()).unwrap().is_some());
    check!(fixture.db.find::<SametFundObject>(sf3_id.to_object_id()).unwrap().is_some());
    check!(released == core(2));
    expected_balance_sam_core += 2;
    check_balances!();

    // Unable to update or delete a fund that does not exist, or one not owned.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf1_id, Some(core(1)), None));
    require_throw!(try_delete_fund(&mut fixture, sam.id, sf1_id));
    require_throw!(try_delete_fund(&mut fixture, sam.id, sf2_id));

    check!(fixture.db.find::<SametFundObject>(sf1_id.to_object_id()).unwrap().is_none());
    check!(fixture.db.find::<SametFundObject>(sf2_id.to_object_id()).unwrap().is_some());
    check!(fixture.db.find::<SametFundObject>(sf3_id.to_object_id()).unwrap().is_some());

    check_balances!();

    {
        // Add Ted to the whitelist and remove Sam.
        let mut wop = AccountWhitelistOperation {
            authorizing_account: sam.id,
            account_to_list: ted.id,
            new_listing: AccountListing::WhiteListed as u8,
            ..AccountWhitelistOperation::default()
        };
        fixture.trx_clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop.clone()));
        wop.account_to_list = sam.id;
        wop.new_listing = AccountListing::NoListing as u8;
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    // Sam is now unable to deposit to the fund.
    require_throw!(try_update_fund(&mut fixture, sam.id, sf3_id, Some(Asset::new(1, eur_id)), None));
    {
        let sfo3 = fund(&fixture, sf3_id);
        check_eq!(sfo3.owner_account, sam.id);
        check_eq!(sfo3.asset_type, eur_id);
        check_eq!(sfo3.balance, 10);
        check_eq!(sfo3.fee_rate, 1u32);
        check_eq!(sfo3.unpaid_amount, 0);
    }
    check_balances!();

    // Sam is still able to withdraw from the fund.
    update_fund(&mut fixture, sam.id, sf3_id, Some(Asset::new(-1, eur_id)), None);
    {
        let sfo3 = fund(&fixture, sf3_id);
        check_eq!(sfo3.owner_account, sam.id);
        check_eq!(sfo3.asset_type, eur_id);
        check_eq!(sfo3.balance, 9);
        check_eq!(sfo3.fee_rate, 1u32);
        check_eq!(sfo3.unpaid_amount, 0);
    }
    expected_balance_sam_eur += 1;
    check_balances!();

    // Sam is still able to update the fee rate.
    update_fund(&mut fixture, sam.id, sf3_id, None, Some(2));
    {
        let sfo3 = fund(&fixture, sf3_id);
        check_eq!(sfo3.owner_account, sam.id);
        check_eq!(sfo3.asset_type, eur_id);
        check_eq!(sfo3.balance, 9);
        check_eq!(sfo3.fee_rate, 2u32);
        check_eq!(sfo3.unpaid_amount, 0);
    }
    check_balances!();

    // Sam is still able to delete the fund.
    let released = delete_fund(&mut fixture, sam.id, sf3_id);
    check!(fixture.db.find::<SametFundObject>(sf3_id.to_object_id()).unwrap().is_none());
    check!(released == Asset::new(9, eur_id));
    expected_balance_sam_eur += 9;
    check_balances!();

    // Sam is unable to recreate the fund.
    require_throw!(try_create_fund(&mut fixture, sam.id, eur_id, 10, 1));
    check_balances!();

    fixture.generate_block();
}

/// `samet_fund_tests/samet_fund_borrow_repay_test`.
#[test]
fn samet_fund_borrow_repay_test() {
    let mut fixture = fixture_for("samet_fund_borrow_repay_test", "samet_fund_tests");
    advance(&mut fixture, hardfork_core_2351_time());

    actors!(fixture, sam, ted, por);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(ted.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd_id = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, usd_id)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd_id)).unwrap();

    let eur_id = create_uia(
        &mut fixture,
        "MYEUR",
        sam.id,
        protocol::types::permissions::IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, eur_id)).unwrap();
    setup_whitelist(&mut fixture, sam.id, eur_id);

    let no_asset_id = AssetId::new(100).unwrap();
    check!(fixture
        .db
        .find::<chain_core::asset::AssetObject>(no_asset_id.to_object_id())
        .unwrap()
        .is_none());

    let mut expected_balance_sam_core = init_amount;
    let mut expected_balance_sam_usd = init_amount;
    let mut expected_balance_sam_eur = init_amount;
    let mut expected_balance_ted_core = init_amount;
    let mut expected_balance_ted_usd = init_amount;
    let mut expected_balance_ted_eur = init_amount;

    macro_rules! check_balances {
        () => {{
            check_eq!(fixture.get_balance(sam.id, core_id), expected_balance_sam_core);
            check_eq!(fixture.get_balance(sam.id, usd_id), expected_balance_sam_usd);
            check_eq!(fixture.get_balance(sam.id, eur_id), expected_balance_sam_eur);
            check_eq!(fixture.get_balance(ted.id, core_id), expected_balance_ted_core);
            check_eq!(fixture.get_balance(ted.id, usd_id), expected_balance_ted_usd);
            check_eq!(fixture.get_balance(ted.id, eur_id), expected_balance_ted_eur);
        }};
    }

    check_balances!();

    // Create funds.
    let sf1_id = create_fund(&mut fixture, sam.id, core_id, 10000, 10000); // 1%
    expected_balance_sam_core -= 10000;
    check_balances!();
    let sf2_id = create_fund(&mut fixture, ted.id, usd_id, 1, 10000000); // 1000%
    expected_balance_ted_usd -= 1;
    check_balances!();
    let sf3_id = create_fund(&mut fixture, sam.id, eur_id, 10, 1);
    expected_balance_sam_eur -= 10;
    check_balances!();

    // Unable to borrow without repayment, or repay without borrowing.
    require_throw!(try_borrow(&mut fixture, sam.id, sf1_id, core(1)));
    require_throw!(try_repay(&mut fixture, sam.id, sf1_id, core(1), core(100)));

    // Valid: borrow and repay.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(1))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(1), core(1))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.owner_account, sam.id);
        check_eq!(s.asset_type, core_id);
        check_eq!(s.balance, 10001);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_sam_core -= 1;
    check_balances!();

    // Valid: borrow multiple times and repay at once.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(1))),
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(2))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(3), core(1))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, 10002);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_sam_core -= 1;
    check_balances!();

    // Valid: borrow with one account and repay with another.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(ted.id, sf1_id, core(5))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(5), core(1))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, 10003);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_ted_core += 5;
    expected_balance_sam_core -= 6;
    check_balances!();

    // Valid: borrow at once, repay several times.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(7))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(3), core(1))),
            Operation::SametFundRepay(make_repay_op(ted.id, sf1_id, core(4), core(1))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, 10005);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_sam_core += 3;
    expected_balance_ted_core -= 5;
    check_balances!();

    // Valid: borrow from multiple funds and repay.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(7))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(3), core(1))),
            Operation::SametFundBorrow(make_borrow_op(ted.id, sf2_id, Asset::new(1, usd_id))),
            Operation::SametFundRepay(make_repay_op(ted.id, sf1_id, core(4), core(1))),
            Operation::SametFundRepay(make_repay_op(
                sam.id,
                sf2_id,
                Asset::new(1, usd_id),
                Asset::new(10, usd_id),
            )),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, 10007);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
        let s = fund(&fixture, sf2_id);
        check_eq!(s.owner_account, ted.id);
        check_eq!(s.asset_type, usd_id);
        check_eq!(s.balance, 11);
        check_eq!(s.fee_rate, 10000000u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_sam_core += 3;
    expected_balance_ted_core -= 5;
    expected_balance_sam_usd -= 11;
    expected_balance_ted_usd += 1;
    check_balances!();

    // Valid: borrow and repay with more fee than enough.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(1))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(1), core(2))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, 10009);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_sam_core -= 2;
    check_balances!();

    // Valid: account whitelisted by asset.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf3_id, Asset::new(1, eur_id))),
            Operation::SametFundRepay(make_repay_op(
                sam.id,
                sf3_id,
                Asset::new(1, eur_id),
                Asset::new(1, eur_id),
            )),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let s = fund(&fixture, sf3_id);
        check_eq!(s.balance, 11);
        check_eq!(s.fee_rate, 1u32);
        check_eq!(s.unpaid_amount, 0);
    }
    expected_balance_sam_eur -= 1;
    check_balances!();

    // Invalid operations.
    {
        let bop = make_borrow_op(sam.id, sf1_id, core(0));
        require_throw!(bop.validate());
        require_throw!(try_propose(&mut fixture, Operation::SametFundBorrow(bop), sam.id));

        let bop = make_borrow_op(sam.id, sf1_id, core(-1));
        require_throw!(bop.validate());
        require_throw!(try_propose(&mut fixture, Operation::SametFundBorrow(bop), sam.id));

        let rop = make_repay_op(sam.id, sf1_id, core(0), core(1));
        require_throw!(rop.validate());
        require_throw!(try_propose(&mut fixture, Operation::SametFundRepay(rop), sam.id));

        let rop = make_repay_op(sam.id, sf1_id, core(-1), core(1));
        require_throw!(rop.validate());
        require_throw!(try_propose(&mut fixture, Operation::SametFundRepay(rop), sam.id));

        let rop = make_repay_op(sam.id, sf1_id, core(1), core(-1));
        require_throw!(rop.validate());
        require_throw!(try_propose(&mut fixture, Operation::SametFundRepay(rop), sam.id));

        let rop = make_repay_op(sam.id, sf1_id, core(1), Asset::new(1, usd_id));
        require_throw!(rop.validate());
        require_throw!(try_propose(&mut fixture, Operation::SametFundRepay(rop), sam.id));
    }

    // Valid: borrow all from a fund.
    let mut expected_sf1_balance = fund(&fixture, sf1_id).balance;
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(to_borrow))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();

        expected_sf1_balance += fund_fee;

        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, expected_sf1_balance);
        check_eq!(s.fee_rate, 10000u32);
        check_eq!(s.unpaid_amount, 0);
        expected_balance_sam_core -= fund_fee;
        check_balances!();
    }

    // Valid: update the fund fee rate after borrowing.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        let bop1 = make_borrow_op(sam.id, sf1_id, core(to_borrow));
        let uop1 = make_update_op(sam.id, sf1_id, None, Some(9999));
        let rop1 = make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee));
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1.clone()),
            Operation::SametFundUpdate(uop1),
            Operation::SametFundRepay(rop1.clone()),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();

        expected_sf1_balance += fund_fee;
        {
            let s = fund(&fixture, sf1_id);
            check_eq!(s.balance, expected_sf1_balance);
            check_eq!(s.fee_rate, 9999u32);
            check_eq!(s.unpaid_amount, 0);
        }
        expected_balance_sam_core -= fund_fee;
        check_balances!();

        // Able to do the same via a proposal.
        let mut cop = ProposalCreateOperation {
            fee_paying_account: sam.id,
            expiration_time: TimePointSec::new(
                fixture.head_block_time().sec_since_epoch() + 300,
            ),
            proposed_ops: vec![
                protocol::core::operations::OpWrapper {
                    op: Operation::SametFundBorrow(bop1),
                },
                protocol::core::operations::OpWrapper {
                    op: Operation::SametFundUpdate(make_update_op(sam.id, sf1_id, None, Some(9998))),
                },
                protocol::core::operations::OpWrapper {
                    op: Operation::SametFundRepay(rop1),
                },
            ],
            ..ProposalCreateOperation::default()
        };
        let _ = &mut cop;
        fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
        let ptx = fixture.push_transaction().unwrap();
        let pid = protocol::types::ids::ProposalId::from_object_id(
            object_id_from_result(ptx.operation_results[0].clone()).unwrap(),
        )
        .unwrap();
        fixture.trx_clear();

        let mut puo = ProposalUpdateOperation {
            proposal: pid,
            fee_paying_account: sam.id,
            ..ProposalUpdateOperation::default()
        };
        puo.active_approvals_to_add.insert(sam.id);
        fixture.trx.operations = vec![Operation::ProposalUpdate(puo)];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();

        check!(fixture
            .db
            .find::<ProposalObject>(pid.to_object_id())
            .unwrap()
            .is_none());

        expected_sf1_balance += fund_fee;
        {
            let s = fund(&fixture, sf1_id);
            check_eq!(s.balance, expected_sf1_balance);
            check_eq!(s.fee_rate, 9998u32);
            check_eq!(s.unpaid_amount, 0);
        }
        expected_balance_sam_core -= fund_fee;
        check_balances!();
    }

    let mut proposals = Vec::new();
    macro_rules! make_proposal_from_trx {
        () => {{
            let mut cop = ProposalCreateOperation {
                fee_paying_account: sam.id,
                expiration_time: TimePointSec::new(
                    fixture.head_block_time().sec_since_epoch() + 30,
                ),
                ..ProposalCreateOperation::default()
            };
            cop.proposed_ops = fixture
                .trx
                .operations
                .iter()
                .cloned()
                .map(|op| protocol::core::operations::OpWrapper { op })
                .collect();
            fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
            let ptx = fixture.push_transaction().unwrap();
            let pid = protocol::types::ids::ProposalId::from_object_id(
                object_id_from_result(ptx.operation_results[0].clone()).unwrap(),
            )
            .unwrap();
            proposals.push(pid);
        }};
    }

    // Invalid: borrow more than available.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance + 1;
        let fund_fee = to_borrow / 100 + 1;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(to_borrow))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee))),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: borrow more than available, in two operations.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance + 1;
        let fund_fee = to_borrow / 100 + 1;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(to_borrow - 2))),
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(2))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee))),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: borrow asset type mismatch.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        let bop1 = make_borrow_op(sam.id, sf1_id, Asset::new(to_borrow, usd_id));
        let rop1 = make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee));
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1.clone()),
            Operation::SametFundRepay(rop1),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();

        let rop1 = make_repay_op(
            sam.id,
            sf1_id,
            Asset::new(to_borrow, usd_id),
            Asset::new(fund_fee, usd_id),
        );
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1),
            Operation::SametFundRepay(rop1),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: repay asset type mismatch.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(to_borrow))),
            Operation::SametFundRepay(make_repay_op(
                sam.id,
                sf1_id,
                Asset::new(to_borrow, usd_id),
                Asset::new(fund_fee, usd_id),
            )),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: repay less than borrowed.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(to_borrow))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(to_borrow - 1), core(fund_fee))),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: repay more than borrowed.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = (to_borrow + 1) / 100 + 1;
        let bop1 = make_borrow_op(sam.id, sf1_id, core(to_borrow));
        let rop1 = make_repay_op(sam.id, sf1_id, core(to_borrow + 1), core(fund_fee));
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1.clone()),
            Operation::SametFundRepay(rop1.clone()),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();

        // Invalid too if repaid more and borrowed again.
        let bop2 = make_borrow_op(sam.id, sf1_id, core(1));
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1),
            Operation::SametFundRepay(rop1),
            Operation::SametFundBorrow(bop2),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: insufficient fund fee paid.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = (to_borrow - 1) / 100;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf1_id, core(to_borrow))),
            Operation::SametFundRepay(make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee))),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: insufficient account balance to repay the debt.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(por.id, sf1_id, core(to_borrow))),
            Operation::SametFundRepay(make_repay_op(por.id, sf1_id, core(to_borrow), core(fund_fee))),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: update the fund balance after borrowing.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        let bop1 = make_borrow_op(sam.id, sf1_id, core(to_borrow));
        let rop1 = make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee));
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1.clone()),
            Operation::SametFundUpdate(make_update_op(sam.id, sf1_id, Some(core(1)), None)),
            Operation::SametFundRepay(rop1.clone()),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();

        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1),
            Operation::SametFundUpdate(make_update_op(sam.id, sf1_id, Some(core(-1)), None)),
            Operation::SametFundRepay(rop1),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: delete the fund after borrowing.
    {
        let balance = fund(&fixture, sf1_id).balance;
        let to_borrow = balance;
        let fund_fee = to_borrow / 100 + 1;
        let bop1 = make_borrow_op(sam.id, sf1_id, core(to_borrow));
        let dop1 = make_delete_op(sam.id, sf1_id);
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1.clone()),
            Operation::SametFundDelete(dop1.clone()),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();

        let rop1 = make_repay_op(sam.id, sf1_id, core(to_borrow), core(fund_fee));
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(bop1),
            Operation::SametFundDelete(dop1),
            Operation::SametFundRepay(rop1),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: the borrow account is not whitelisted by asset.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(ted.id, sf3_id, Asset::new(1, eur_id))),
            Operation::SametFundRepay(make_repay_op(
                sam.id,
                sf3_id,
                Asset::new(1, eur_id),
                Asset::new(1, eur_id),
            )),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }
    // Invalid: the repay account is not whitelisted by asset.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(sam.id, sf3_id, Asset::new(1, eur_id))),
            Operation::SametFundRepay(make_repay_op(
                ted.id,
                sf3_id,
                Asset::new(1, eur_id),
                Asset::new(1, eur_id),
            )),
        ];
        require_throw!(fixture.push_transaction());
        make_proposal_from_trx!();
    }

    fixture.generate_block();

    // Nothing changed.
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.owner_account, sam.id);
        check_eq!(s.asset_type, core_id);
        check_eq!(s.balance, expected_sf1_balance);
        check_eq!(s.fee_rate, 9998u32);
        check_eq!(s.unpaid_amount, 0);
    }
    check_balances!();

    // Approve the proposals.
    for pid in &proposals {
        let required: Vec<AccountId> = {
            let p = fixture
                .db
                .get::<ProposalObject>(pid.to_object_id())
                .unwrap();
            p.required_active_approvals.iter().copied().collect()
        };
        let mut puo = ProposalUpdateOperation {
            proposal: *pid,
            fee_paying_account: sam.id,
            ..ProposalUpdateOperation::default()
        };
        for required in required {
            puo.active_approvals_to_add.insert(required);
        }
        fixture.trx.operations = vec![Operation::ProposalUpdate(puo)];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();

        // Approved but failed to execute.
        let p = fixture
            .db
            .get::<ProposalObject>(pid.to_object_id())
            .unwrap();
        check!(!p.fail_reason.is_empty());
        check_eq!(p.required_active_approvals, p.available_active_approvals);

        // Nothing changed.
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, expected_sf1_balance);
        check_eq!(s.fee_rate, 9998u32);
        check_eq!(s.unpaid_amount, 0);
        check_balances!();
    }

    // Time goes by: the proposals expire.
    let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 300);
    advance(&mut fixture, target);
    for pid in &proposals {
        check!(fixture
            .db
            .find::<ProposalObject>(pid.to_object_id())
            .unwrap()
            .is_none());
    }

    // Nothing changed.
    {
        let s = fund(&fixture, sf1_id);
        check_eq!(s.balance, expected_sf1_balance);
        check_eq!(s.fee_rate, 9998u32);
        check_eq!(s.unpaid_amount, 0);
    }
    check_balances!();
}

/// `samet_fund_tests/samet_fund_apis_test`.
#[test]
fn samet_fund_apis_test() {
    let mut app_fixture = AppFixture::for_test("samet_fund_apis_test", "samet_fund_tests");
    let fixture = &mut app_fixture.fixture;
    advance(fixture, hardfork_core_2351_time());

    actors!(*fixture, sam, ted);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(ted.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let usd_id = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, usd_id)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd_id)).unwrap();
    let eur_id = create_uia(
        fixture,
        "MYEUR",
        sam.id,
        protocol::types::permissions::IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, eur_id)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, eur_id)).unwrap();

    let sf1_id = create_fund(fixture, sam.id, core_id, 10000, 10000);
    let sf2_id = create_fund(fixture, ted.id, usd_id, 1, 10000000);
    let sf3_id = create_fund(fixture, sam.id, eur_id, 10, 1);
    let sf4_id = create_fund(fixture, sam.id, eur_id, 10, 2);
    let sf5_id = create_fund(fixture, sam.id, usd_id, 100, 20);
    let sf6_id = create_fund(fixture, ted.id, usd_id, 1000, 200);

    fixture.generate_block();

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);

        // List all funds.
        let funds = db_api.list_samet_funds(None, None).unwrap();
        check_eq!(funds.len(), 6usize);
        check_eq!(funds.first().unwrap().base.id, sf1_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf6_id.to_object_id());

        // Pagination: the first page.
        let funds = db_api.list_samet_funds(Some(5), None).unwrap();
        check_eq!(funds.len(), 5usize);
        check_eq!(funds.first().unwrap().base.id, sf1_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf5_id.to_object_id());

        // Pagination: the last page.
        let funds = db_api.list_samet_funds(Some(5), Some(sf3_id)).unwrap();
        check_eq!(funds.len(), 4usize);
        check_eq!(funds.first().unwrap().base.id, sf3_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf6_id.to_object_id());

        // Limit too large.
        require_throw!(db_api.list_samet_funds(Some(102), None));

        // All funds owned by Sam.
        let funds = db_api
            .get_samet_funds_by_owner("sam", None, None)
            .unwrap();
        check_eq!(funds.len(), 4usize);
        check_eq!(funds.first().unwrap().base.id, sf1_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf5_id.to_object_id());

        // Pagination: the first page.
        let funds = db_api
            .get_samet_funds_by_owner("sam", Some(3), None)
            .unwrap();
        check_eq!(funds.len(), 3usize);
        check_eq!(funds.first().unwrap().base.id, sf1_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf4_id.to_object_id());

        // Pagination: another page.
        let funds = db_api
            .get_samet_funds_by_owner("sam", Some(3), Some(sf2_id))
            .unwrap();
        check_eq!(funds.len(), 3usize);
        check_eq!(funds.first().unwrap().base.id, sf3_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf5_id.to_object_id());

        // The first page of Ted's funds, by numeric account id.
        let ted_name = format!("1.2.{}", ted.id.instance);
        let funds = db_api
            .get_samet_funds_by_owner(&ted_name, Some(3), None)
            .unwrap();
        check_eq!(funds.len(), 2usize);
        check_eq!(funds.first().unwrap().base.id, sf2_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf6_id.to_object_id());

        // Nonexistent account.
        require_throw!(db_api.get_samet_funds_by_owner("nonexistent-account", None, None));

        // Limit too large.
        require_throw!(db_api.get_samet_funds_by_owner("ted", Some(102), None));

        // All funds whose asset type is USD.
        let funds = db_api
            .get_samet_funds_by_asset("MYUSD", None, None)
            .unwrap();
        check_eq!(funds.len(), 3usize);
        check_eq!(funds.first().unwrap().base.id, sf2_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf6_id.to_object_id());

        // Pagination: the first page.
        let funds = db_api
            .get_samet_funds_by_asset("MYUSD", Some(2), None)
            .unwrap();
        check_eq!(funds.len(), 2usize);
        check_eq!(funds.first().unwrap().base.id, sf2_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf5_id.to_object_id());

        // Pagination: another page.
        let funds = db_api
            .get_samet_funds_by_asset("MYUSD", Some(2), Some(sf4_id))
            .unwrap();
        check_eq!(funds.len(), 2usize);
        check_eq!(funds.first().unwrap().base.id, sf5_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf6_id.to_object_id());

        // The first page of funds whose asset type is CORE.
        let funds = db_api
            .get_samet_funds_by_asset("1.3.0", Some(2), None)
            .unwrap();
        check_eq!(funds.len(), 1usize);
        check_eq!(funds.first().unwrap().base.id, sf1_id.to_object_id());
        check_eq!(funds.last().unwrap().base.id, sf1_id.to_object_id());

        // Nonexistent asset.
        require_throw!(db_api.get_samet_funds_by_asset("NOSUCHASSET", None, None));

        // Limit too large.
        require_throw!(db_api.get_samet_funds_by_asset("MYUSD", Some(102), None));
    });
}

/// `samet_fund_tests/samet_fund_account_history_test`.
#[test]
fn samet_fund_account_history_test() {
    let mut fixture = fixture_for("samet_fund_account_history_test", "samet_fund_tests");
    advance(&mut fixture, hardfork_core_2351_time());

    actors!(fixture, sam, ted);
    let init_amount = 10000000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    fixture.fund(sam.id, core(init_amount)).unwrap();
    fixture.fund(ted.id, core(init_amount)).unwrap();

    let core_id = AssetId::default();
    let sf1_id = create_fund(&mut fixture, sam.id, core_id, 10000, 10000);

    let app = start_account_history(&mut fixture);
    generate_block_with_history(&mut fixture, &app);

    {
        let histories = relative_account_history(&fixture, sam.id, 0, 1, 0);
        check_eq!(histories.len(), 1usize);
        check!(matches!(histories[0].op, Operation::SametFundCreate(_)));

        let histories = relative_account_history(&fixture, ted.id, 0, 1, 0);
        check_eq!(histories.len(), 1usize);
        check!(matches!(histories[0].op, Operation::Transfer(_)));
    }

    // Ted borrows and repays.
    {
        fixture.trx.operations = vec![
            Operation::SametFundBorrow(make_borrow_op(ted.id, sf1_id, core(1))),
            Operation::SametFundRepay(make_repay_op(ted.id, sf1_id, core(1), core(1))),
        ];
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    generate_block_with_history(&mut fixture, &app);

    {
        let histories = relative_account_history(&fixture, sam.id, 0, 2, 0);
        check_eq!(histories.len(), 2usize);
        check!(matches!(histories[0].op, Operation::SametFundRepay(_)));
        check!(matches!(histories[1].op, Operation::SametFundBorrow(_)));

        let histories_ted = relative_account_history(&fixture, ted.id, 0, 2, 0);
        check_eq!(histories_ted.len(), 2usize);
        check_eq!(histories[0].base.id, histories_ted[0].base.id);
        check_eq!(histories[1].base.id, histories_ted[1].base.id);
    }
}

/// `history_api::get_relative_account_history( account, stop, limit, start )`
/// as the C++ walks the account history index: a descending walk from
/// `upper_bound((account, start))` (which includes `start` itself) down to the
/// entry at `lower_bound((account, stop))` (a do-while, so the stop entry is
/// pushed too), bounded by `limit`.
///
/// `app-core`'s port of the same method starts one entry lower (an exclusive
/// range), so this test reads the index with the C++ bounds; the discrepancy
/// is documented in the module doc.
fn relative_account_history(
    fixture: &DatabaseFixture,
    account: AccountId,
    stop: u64,
    limit: u32,
    start: u64,
) -> Vec<chain_core::history::OperationHistoryObject> {
    let stats = fixture.db.get_account_stats_by_owner(account);
    let start = if start == 0 {
        stats.total_ops
    } else {
        stats.total_ops.min(start)
    };
    let mut result = Vec::new();
    if start >= stop && start > stats.removed_ops && limit > 0 {
        let index = fixture
            .db
            .get_index_type::<chain_core::history::AccountHistoryIndex>()
            .unwrap();
        let by_seq = &index.indices().by_seq;
        let entries: Vec<_> = by_seq
            .range((account, 0)..=(account, start))
            .map(|(key, id)| (*key, *id))
            .collect();
        for (key, id) in entries.into_iter().rev() {
            let history = fixture
                .db
                .get::<chain_core::history::AccountHistoryObject>(id)
                .unwrap();
            let op = fixture
                .db
                .get::<chain_core::history::OperationHistoryObject>(
                    history.operation_id.to_object_id(),
                )
                .unwrap();
            result.push(op.clone());
            if key.1 <= stop || result.len() >= limit as usize {
                break;
            }
        }
    }
    result
}
