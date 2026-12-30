//! Port of `tests/tests/credit_offer_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( credit_offer_tests,
//! database_fixture )`. Credit offers and deals are chain-level objects, so
//! every case uses the [`DatabaseFixture`] directly, except
//! `credit_offer_apis_test`, which calls the `database_api` methods through
//! [`AppFixture`].
//!
//! The C++ fixture's credit helpers (`create_credit_offer`,
//! `update_credit_offer`, `delete_credit_offer`, `borrow_from_credit_offer`,
//! `repay_credit_deal`, ...) are ported in [`crate::helpers`], since they are
//! `database_fixture` members in the C++.
//!
//! `credit_offer_crud_and_proposal_test_after_hf2595` and
//! `credit_offer_borrow_repay_test_after_hf2595` are `INVOKE`s of the case
//! above them with the fixture's `hf2595` flag set; the port factors each body
//! into a `pass_*` function taking that flag, as `smartcoin_tests` does for its
//! `INVOKE` cases.
//!
//! # Deliberate differences
//!
//! - `credit_deal_auto_repay_test` checks the `history_api` results at its end.
//!   The C++ fixture's application always loads the `account_history` plugin,
//!   and its `applied_block` signal processes each block while the applied
//!   operations are still live. The port starts the same plugin by hand
//!   ([`start_account_history`]) and feeds it every block
//!   ([`apply_block_to_history`]), reading the block's operations from
//!   [`chain_core::database::Database::get_last_applied_operations`], which
//!   chain-core keeps for exactly this after-the-block dispatch.
//! - The history query itself: `app-core`'s
//!   `HistoryApi::get_relative_account_history` starts its walk one entry below
//!   the C++ `upper_bound` (an exclusive range), so it drops the newest
//!   operation. `app-core` is outside this migration task's scope, so
//!   [`relative_account_history`] queries the same index with the C++ bounds.
//! - `create_credit_offer`, `update_credit_offer`, ... return `Result` values
//!   where the C++ throws (`fc::exception`), and the C++ `BOOST_CHECK_THROW`s
//!   become [`require_throw!`] on them. The C++ helpers that return an object
//!   reference return the object id instead, as the parity fixture does.

use app_core::config_util::OptionsMap;
use app_core::database_api::DatabaseApi;
use app_core::plugin::AbstractPlugin;
use chain_core::defi::{CreditDealObject, CreditOfferObject};
use chain_core::hardfork::{
    hardfork_core_2262_time, hardfork_core_2362_time, hardfork_core_2595_time,
};
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check, check_eq, require, require_eq, require_throw};
use plugin_account_history::plugin::AccountHistoryPlugin;
use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::AssetUpdateOperation;
use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
use protocol::auth::compat::{FlatMap, FlatSet};
use protocol::core::base::{ObjectIdSet, TimePointSec};
use protocol::core::block::SignedBlock;
use protocol::core::operations::Operation;
use protocol::ops::credit::CreditDealExpiredOperation;
use protocol::types::config::{
    BLOCKCHAIN_PRECISION, MAX_CREDIT_DEAL_SECS, MAX_CREDIT_OFFER_DAYS, MAX_CREDIT_OFFER_SECS,
    MAX_SHARE_SUPPLY, TEMP_ACCOUNT,
};
use protocol::types::ids::{AccountId, AssetId, CreditDealId, CreditOfferId};
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::{
    borrow_from_credit_offer, borrow_from_credit_offer_with, create_credit_offer,
    create_uia, delete_credit_offer, make_credit_deal_repay_op, make_credit_deal_update_op,
    make_credit_offer_accept_op, make_credit_offer_create_op, make_credit_offer_delete_op,
    make_credit_offer_update_op, repay_credit_deal, try_propose, update_credit_deal,
    update_credit_offer, AppFixture,
};
use crate::test_setup::fixture_for;

/// `GRAPHENE_BLOCKCHAIN_PRECISION * 10000000`, the C++ `init_amount`.
const INIT_AMOUNT: i64 = 10_000_000 * BLOCKCHAIN_PRECISION as i64;

/// `fc::days(n)` as seconds.
fn days(n: u32) -> u32 {
    n * 86_400
}

/// `fc::minutes(n)` as seconds.
fn minutes(n: u32) -> u32 {
    n * 60
}

/// `fc::seconds(n)`: the identity, for symmetry with [`days`] and [`minutes`].
fn seconds(n: u32) -> u32 {
    n
}

/// A `flat_map<asset_id_type, price>` built from pairs, as the C++ declares
/// and fills one.
fn collateral_map(entries: &[(AssetId, Price)]) -> protocol::ops::credit::CollateralMap {
    let mut map = protocol::ops::credit::CollateralMap::new();
    for (asset, price) in entries {
        map.insert(*asset, *price);
    }
    map
}

/// A `flat_map<account_id_type, share_type>` built from pairs.
fn borrowers_map(entries: &[(AccountId, i64)]) -> protocol::ops::credit::BorrowersMap {
    let mut map = protocol::ops::credit::BorrowersMap::new();
    for (account, amount) in entries {
        map.insert(*account, (*amount).into());
    }
    map
}

/// `price( asset( base_amount, base_id ), asset( quote_amount, quote_id ) )`.
fn price(base_amount: i64, base_id: AssetId, quote_amount: i64, quote_id: AssetId) -> Price {
    Price::new(
        Asset::new(base_amount, base_id),
        Asset::new(quote_amount, quote_id),
    )
}

/// The C++ `check_balances` lambda: every `(account, asset, expected)` triple
/// against the database.
fn check_balances(fixture: &DatabaseFixture, expected: &[(AccountId, AssetId, i64)]) {
    for (account, asset, amount) in expected {
        check_eq!(fixture.get_balance(*account, *asset), *amount);
    }
}

/// `coo.acceptable_collateral == collateral_map` between the offer object's
/// [`FlatMap`] and the operation's `flat_map<asset_id_type, price>`.
fn collateral_eq(
    actual: &FlatMap<AssetId, Price>,
    expected: &protocol::ops::credit::CollateralMap,
) -> bool {
    actual.iter().eq(expected.iter())
}

/// `coo.acceptable_borrowers == borrower_map` between the offer object's
/// [`FlatMap`] and the operation's `flat_map<account_id_type, share_type>`.
fn borrowers_eq(
    actual: &FlatMap<AccountId, chain_core::helpers::ShareType>,
    expected: &protocol::ops::credit::BorrowersMap,
) -> bool {
    actual
        .iter()
        .map(|(account, amount)| (*account, *amount))
        .eq(expected.iter().map(|(account, amount)| (*account, amount.get())))
}

/// `BOOST_REQUIRE( !db.find( id ) )` for an object id.
fn require_no_object<T>(fixture: &DatabaseFixture, id: protocol::types::object_id::ObjectIdType)
where
    T: chain_core::prelude::AbstractObject,
{
    require!(fixture.db.find::<T>(id).unwrap().is_none());
}

/// `BOOST_REQUIRE( db.find( id ) )` for an object id.
fn require_object<T>(fixture: &DatabaseFixture, id: protocol::types::object_id::ObjectIdType)
where
    T: chain_core::prelude::AbstractObject,
{
    require!(fixture.db.find::<T>(id).unwrap().is_some());
}

/// `credit_offer_tests/credit_offer_hardfork_time_test`: before the core-2362
/// hard fork, no credit operation can be created, updated, deleted, accepted,
/// repaid or proposed.
#[test]
fn credit_offer_hardfork_time_test() {
    let mut fixture = fixture_for("credit_offer_hardfork_time_test", "credit_offer_tests");

    // Proceeds to a recent hard fork
    fixture
        .generate_blocks_until(hardfork_core_2262_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();

    actors!(fixture, sam);
    let sam_id = sam.id;

    let init_amount = INIT_AMOUNT;
    fixture
        .fund(sam_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();

    let core_id = AssetId::default();

    let usd_id = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, usd_id))
        .unwrap();

    // Before the hard fork, unable to create a credit offer or transact
    // against a credit offer or a credit deal, or do any of them with
    // proposals
    let collateral = collateral_map(&[(
        usd_id,
        price(1, core_id, 1, usd_id),
    )]);
    let disable_time1 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + days(1),
    );
    require_throw!(create_credit_offer(
        &mut fixture,
        sam_id,
        core_id,
        10000,
        100,
        3600,
        0,
        false,
        disable_time1,
        collateral.clone(),
        borrowers_map(&[]),
    ));

    let tmp_co_id = CreditOfferId::default();
    let tmp_cd_id = CreditDealId::default();
    require_throw!(delete_credit_offer(&mut fixture, sam_id, tmp_co_id));
    require_throw!(update_credit_offer(
        &mut fixture,
        sam_id,
        tmp_co_id,
        Some(Asset::new(100, core_id)),
        Some(200),
        None,
        None,
        None,
        None,
        None,
        None,
    ));
    require_throw!(borrow_from_credit_offer(
        &mut fixture,
        sam_id,
        tmp_co_id,
        Asset::new(100, core_id),
        Asset::new(1000, usd_id),
    ));
    require_throw!(repay_credit_deal(
        &mut fixture,
        sam_id,
        tmp_cd_id,
        Asset::new(100, core_id),
        Asset::new(100, core_id),
    ));

    let cop = make_credit_offer_create_op(
        sam_id,
        core_id,
        10000,
        100,
        3600,
        0,
        false,
        disable_time1,
        collateral.clone(),
        borrowers_map(&[]),
    );
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditOfferCreate(cop),
        TEMP_ACCOUNT
    ));

    let dop = make_credit_offer_delete_op(sam_id, tmp_co_id);
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditOfferDelete(dop),
        TEMP_ACCOUNT
    ));

    let uop = make_credit_offer_update_op(
        sam_id,
        tmp_co_id,
        Some(Asset::new(100, core_id)),
        Some(200),
        None,
        None,
        None,
        None,
        None,
        None,
    );
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditOfferUpdate(uop),
        TEMP_ACCOUNT
    ));

    let aop = make_credit_offer_accept_op(
        sam_id,
        tmp_co_id,
        Asset::new(100, core_id),
        Asset::new(1000, usd_id),
        1_000_000,
        0,
        None,
    );
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditOfferAccept(aop),
        TEMP_ACCOUNT
    ));

    let rop = make_credit_deal_repay_op(
        sam_id,
        tmp_cd_id,
        Asset::new(100, core_id),
        Asset::new(100, core_id),
    );
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditDealRepay(rop),
        TEMP_ACCOUNT
    ));

    let eop = CreditDealExpiredOperation {
        deal_id: tmp_cd_id,
        offer_id: tmp_co_id,
        offer_owner: sam_id,
        borrower: AccountId::default(),
        unpaid_amount: Asset::new(1, core_id),
        collateral: Asset::new(2, usd_id),
        fee_rate: 1,
        ..CreditDealExpiredOperation::default()
    };
    require_throw!(eop.validate());
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditDealExpired(eop.clone()),
        TEMP_ACCOUNT
    ));

    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::CreditDealExpired(eop));
    fixture.set_fees();
    require_throw!(fixture.validate());
    fixture.set_expiration();
    require_throw!(fixture.push_transaction());
}

/// `credit_offer_tests/credit_offer_crud_and_proposal_test`, shared with
/// `credit_offer_crud_and_proposal_test_after_hf2595` as `INVOKE` shares it.
///
/// `hf2595` is the fixture's flag: it only chooses how far the chain advances
/// at the start (the C++ `if( hf2595 )`).
fn pass_credit_offer_crud_and_proposal(test_name: &str, hf2595: bool) {
    let mut fixture = fixture_for(test_name, "credit_offer_tests");

    // Pass the hard fork time
    let hardfork_time = if hf2595 {
        hardfork_core_2595_time()
    } else {
        hardfork_core_2362_time()
    };
    fixture
        .generate_blocks_until(hardfork_time, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, sam, ted, por);
    let sam_id = sam.id;
    let ted_id = ted.id;
    let por_id = por.id;

    let init_amount = INIT_AMOUNT;
    fixture
        .fund(sam_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();
    fixture
        .fund(ted_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();

    let core_id = AssetId::default();

    let usd_id = fixture.create_user_issued_asset("MYUSD").unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, usd_id))
        .unwrap();
    fixture
        .issue_uia(ted_id, Asset::new(init_amount, usd_id))
        .unwrap();

    let eur_id = create_uia(
        &mut fixture,
        "MYEUR",
        sam_id,
        IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(ted_id, Asset::new(init_amount, eur_id))
        .unwrap();

    // Make a whitelist
    {
        let mut uop = AssetUpdateOperation {
            asset_to_update: eur_id,
            issuer: sam_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        // The whitelist is managed by Sam
        uop.new_options.whitelist_authorities.insert(sam_id);
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(uop));
        fixture.push_transaction().unwrap();

        // Upgrade Sam so that he can manage the whitelist
        fixture.upgrade_to_lifetime_member(sam_id).unwrap();

        // Add Sam to the whitelist, but do not add others
        let wop = AccountWhitelistOperation {
            authorizing_account: sam_id,
            account_to_list: sam_id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    let no_asset_id = AssetId::new(core_id.instance + 100).unwrap();
    require_no_object::<chain_core::asset::AssetObject>(&fixture, no_asset_id.to_object_id());

    let no_account_id = AccountId::new(sam_id.instance + 1000).unwrap();
    require_no_object::<chain_core::account::AccountObject>(
        &fixture,
        no_account_id.to_object_id(),
    );

    // Able to propose
    let tmp_co_id = CreditOfferId::default();
    let tmp_cd_id = CreditDealId::default();
    {
        let collateral = collateral_map(&[(usd_id, price(1, core_id, 1, usd_id))]);

        let cop = make_credit_offer_create_op(
            sam_id,
            core_id,
            10000,
            100,
            3600,
            0,
            false,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + days(1)),
            collateral,
            borrowers_map(&[]),
        );
        try_propose(&mut fixture, Operation::CreditOfferCreate(cop), TEMP_ACCOUNT).unwrap();

        let dop = make_credit_offer_delete_op(sam_id, tmp_co_id);
        try_propose(&mut fixture, Operation::CreditOfferDelete(dop), TEMP_ACCOUNT).unwrap();

        let uop = make_credit_offer_update_op(
            sam_id,
            tmp_co_id,
            Some(Asset::new(100, core_id)),
            Some(200),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        try_propose(&mut fixture, Operation::CreditOfferUpdate(uop), TEMP_ACCOUNT).unwrap();

        let aop = make_credit_offer_accept_op(
            sam_id,
            tmp_co_id,
            Asset::new(100, core_id),
            Asset::new(1000, usd_id),
            1_000_000,
            0,
            None,
        );
        try_propose(&mut fixture, Operation::CreditOfferAccept(aop), TEMP_ACCOUNT).unwrap();

        let rop = make_credit_deal_repay_op(
            sam_id,
            tmp_cd_id,
            Asset::new(100, core_id),
            Asset::new(100, core_id),
        );
        try_propose(&mut fixture, Operation::CreditDealRepay(rop), TEMP_ACCOUNT).unwrap();
    }

    // Test virtual operation
    {
        let eop = CreditDealExpiredOperation {
            deal_id: tmp_cd_id,
            offer_id: tmp_co_id,
            offer_owner: sam_id,
            borrower: AccountId::default(),
            unpaid_amount: Asset::new(1, core_id),
            collateral: Asset::new(2, usd_id),
            fee_rate: 1,
            ..CreditDealExpiredOperation::default()
        };
        require_throw!(eop.validate());
        require_throw!(try_propose(
            &mut fixture,
            Operation::CreditDealExpired(eop.clone()),
            TEMP_ACCOUNT
        ));

        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::CreditDealExpired(eop));
        fixture.set_fees();
        require_throw!(fixture.validate());
        fixture.set_expiration();
        require_throw!(fixture.push_transaction());
    }

    let mut expected_balance_sam_core = init_amount;
    let mut expected_balance_sam_usd = init_amount;
    let mut expected_balance_sam_eur = init_amount;
    let mut expected_balance_ted_core = init_amount;
    let mut expected_balance_ted_usd = init_amount;
    let mut expected_balance_ted_eur = init_amount;

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Able to create credit offers with valid data
    // 1.
    let disable_time1 = TimePointSec::new(fixture.head_block_time().sec_since_epoch() - minutes(1)); // a time in the past

    let collateral_map1 = collateral_map(&[(usd_id, price(1, core_id, 2, usd_id))]);

    let co1_id = create_credit_offer(
        &mut fixture,
        sam_id,
        core_id,
        10000,
        100,
        3600,
        0,
        false,
        disable_time1,
        collateral_map1.clone(),
        borrowers_map(&[]),
    )
    .unwrap();
    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, core_id);
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 10000);
        check_eq!(offer.fee_rate, 100u32);
        check_eq!(offer.max_duration_seconds, 3600u32);
        check_eq!(offer.min_deal_amount, 0);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map1));
        check!(offer.acceptable_borrowers.is_empty());
    }

    expected_balance_sam_core -= 10000;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // 2.
    let duration2 = MAX_CREDIT_DEAL_SECS as u32;
    let disable_time2 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + days(MAX_CREDIT_OFFER_DAYS as u32),
    );

    let collateral_map2 = collateral_map(&[
        (core_id, price(2, usd_id, 3, core_id)),
        (eur_id, price(3, usd_id, 4, eur_id)),
    ]);

    let borrower_map2 = borrowers_map(&[
        (AccountId::default(), 0),
        (sam_id, 1),
        (ted_id, MAX_SHARE_SUPPLY),
    ]);

    let co2_id = create_credit_offer(
        &mut fixture,
        ted_id,
        usd_id,
        1,
        10000000,
        duration2,
        10000,
        true,
        disable_time2,
        collateral_map2.clone(),
        borrower_map2.clone(),
    )
    .unwrap();
    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, ted_id);
        check_eq!(offer.asset_type, usd_id);
        check_eq!(offer.total_balance, 1);
        check_eq!(offer.current_balance, 1);
        check_eq!(offer.fee_rate, 10000000u32);
        check_eq!(offer.max_duration_seconds, duration2);
        check_eq!(offer.min_deal_amount, 10000);
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time2);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map2));
        check!(borrowers_eq(&offer.acceptable_borrowers, &borrower_map2));
    }

    expected_balance_ted_usd -= 1;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // 3.
    // A time far in the future
    let disable_time3 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + seconds(MAX_CREDIT_OFFER_SECS as u32 + 1),
    );

    let collateral_map3 = collateral_map(&[(usd_id, price(1, eur_id, 2, usd_id))]);

    // Account is whitelisted
    let co3_id = create_credit_offer(
        &mut fixture,
        sam_id,
        eur_id,
        10,
        1,
        30,
        1,
        false,
        disable_time3,
        collateral_map3.clone(),
        borrowers_map(&[]),
    )
    .unwrap();
    {
        let offer = fixture.db.get::<CreditOfferObject>(co3_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, eur_id);
        check_eq!(offer.total_balance, 10);
        check_eq!(offer.current_balance, 10);
        check_eq!(offer.fee_rate, 1u32);
        check_eq!(offer.max_duration_seconds, 30u32);
        check_eq!(offer.min_deal_amount, 1);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time3);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map3));
        check!(offer.acceptable_borrowers.is_empty());
    }

    expected_balance_sam_eur -= 10;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Unable to create a credit offer with invalid data
    let too_big_duration = MAX_CREDIT_DEAL_SECS as u32 + 1;
    let too_late_disable_time = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + seconds(MAX_CREDIT_OFFER_SECS as u32 + 1),
    );

    let empty_collateral_map = collateral_map(&[]);

    let invalid_collateral_map1_1 = collateral_map(&[(usd_id, price(1, core_id, 0, usd_id))]); // zero amount

    let invalid_collateral_map1_2 = collateral_map(&[(usd_id, price(1, core_id, 2, eur_id))]); // quote asset type mismatch

    let invalid_collateral_map1_3 = collateral_map(&[
        (usd_id, price(1, core_id, 2, usd_id)),
        (eur_id, price(1, core_id, 2, usd_id)), // quote asset type mismatch
    ]);

    // amount too big
    let invalid_collateral_map1_4 =
        collateral_map(&[(usd_id, price(MAX_SHARE_SUPPLY + 1, core_id, 1, usd_id))]);

    // base asset type mismatch
    let invalid_collateral_map1_5 = collateral_map(&[(usd_id, price(2, usd_id, 1, core_id))]);

    let invalid_collateral_map1_6 = collateral_map(&[
        (usd_id, price(1, core_id, 2, usd_id)),
        (eur_id, price(1, usd_id, 2, eur_id)), // base asset type mismatch
    ]);

    // asset does not exist
    let invalid_collateral_map1_7 =
        collateral_map(&[(no_asset_id, price(1, core_id, 2, no_asset_id))]);

    // negative amount
    let invalid_borrower_map2_1 = borrowers_map(&[
        (AccountId::default(), 0),
        (sam_id, -1),
        (ted_id, MAX_SHARE_SUPPLY),
    ]);

    // amount too big
    let invalid_borrower_map2_2 = borrowers_map(&[
        (AccountId::default(), 0),
        (sam_id, 1),
        (ted_id, MAX_SHARE_SUPPLY + 1),
    ]);

    // account does not exist
    let invalid_borrower_map2_3 = borrowers_map(&[
        (AccountId::default(), 0),
        (sam_id, 1),
        (ted_id, MAX_SHARE_SUPPLY),
        (no_account_id, 1),
    ]);

    // Non-positive balance
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, core_id, 0, 100, 3600, 0, false, disable_time1,
        collateral_map1.clone(), borrowers_map(&[]),
    ));
    require_throw!(create_credit_offer(
        &mut fixture, ted_id, usd_id, -1, 10000000, duration2, 10000, true, disable_time2,
        collateral_map2.clone(), borrower_map2.clone(),
    ));
    // Insufficient account balance
    require_throw!(create_credit_offer(
        &mut fixture, por_id, usd_id, 1, 10000000, duration2, 10000, true, disable_time2,
        collateral_map2.clone(), borrower_map2.clone(),
    ));
    // Nonexistent asset type
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, no_asset_id, 10000, 100, 3600, 0, false, disable_time1,
        collateral_map1.clone(), borrowers_map(&[]),
    ));
    // Duration too big
    require_throw!(create_credit_offer(
        &mut fixture, ted_id, usd_id, 1, 10000000, too_big_duration, 10000, true, disable_time2,
        collateral_map2.clone(), borrower_map2.clone(),
    ));
    // Negative minimum deal amount
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, core_id, 10000, 100, 3600, -1, false, disable_time1,
        collateral_map1.clone(), borrowers_map(&[]),
    ));
    // Too big minimum deal amount
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, core_id, 10000, 100, 3600, MAX_SHARE_SUPPLY + 1, false,
        disable_time1, collateral_map1.clone(), borrowers_map(&[]),
    ));
    // Auto-disable time in the past and the offer is enabled
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, core_id, 10000, 100, 3600, 0, true, disable_time1,
        collateral_map1.clone(), borrowers_map(&[]),
    ));
    // Auto-disable time too late
    require_throw!(create_credit_offer(
        &mut fixture, ted_id, usd_id, 1, 10000000, duration2, 10000, true,
        too_late_disable_time, collateral_map2.clone(), borrower_map2.clone(),
    ));
    // Empty allowed collateral map
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, core_id, 10000, 100, 3600, 0, false, disable_time1,
        empty_collateral_map.clone(), borrowers_map(&[]),
    ));
    // Invalid allowed collateral map
    for map in [
        &invalid_collateral_map1_1,
        &invalid_collateral_map1_2,
        &invalid_collateral_map1_3,
        &invalid_collateral_map1_4,
        &invalid_collateral_map1_5,
        &invalid_collateral_map1_6,
        &invalid_collateral_map1_7,
    ] {
        require_throw!(create_credit_offer(
            &mut fixture, sam_id, core_id, 10000, 100, 3600, 0, false, disable_time1,
            map.clone(), borrowers_map(&[]),
        ));
    }
    // Invalid acceptable borrowers map
    for map in [
        &invalid_borrower_map2_1,
        &invalid_borrower_map2_2,
        &invalid_borrower_map2_3,
    ] {
        require_throw!(create_credit_offer(
            &mut fixture, ted_id, usd_id, 1, 10000000, duration2, 10000, true, disable_time2,
            collateral_map2.clone(), map.clone(),
        ));
    }
    // Account is not whitelisted
    require_throw!(create_credit_offer(
        &mut fixture, ted_id, eur_id, 10, 1, 30, 1, false, disable_time3,
        collateral_map3.clone(), borrowers_map(&[]),
    ));

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Uable to update a credit offer with invalid data
    // Changes nothing
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, None, None, None, None, None, None
    ));
    // Object owner mismatch
    require_throw!(update_credit_offer(
        &mut fixture, ted_id, co1_id, Some(Asset::new(1, core_id)), None, None, None, None,
        None, None, None
    ));
    // Zero delta
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(0, core_id)), None, None, None, None,
        None, None, None
    ));
    // Asset type mismatch
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(1, usd_id)), None, None, None, None,
        None, None, None
    ));
    // Trying to withdraw too much
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(-10000, core_id)), None, None, None,
        None, None, None, None
    ));
    // Insufficient account balance
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(init_amount, core_id)), None, None,
        None, None, None, None, None
    ));
    // Duration too big
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, Some(too_big_duration), None, None, None,
        None, None
    ));
    // Invalid minimum deal amount
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, None, Some(-1), None, None, None, None
    ));
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, None, Some(MAX_SHARE_SUPPLY + 1), None,
        None, None, None
    ));
    // Enabled but auto-disable time in the past
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, None, None, Some(true), None, None, None
    ));
    require_throw!(update_credit_offer(
        &mut fixture, ted_id, co2_id, None, None, None, None, None, Some(disable_time1), None,
        None
    ));
    // Enabled but auto-disable time too late
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co3_id, None, None, None, None, Some(true), None, None, None
    ));
    require_throw!(update_credit_offer(
        &mut fixture, ted_id, co2_id, None, None, None, None, None, Some(disable_time3), None,
        None
    ));
    // Invalid collateral map
    for map in [
        &empty_collateral_map,
        &invalid_collateral_map1_1,
        &invalid_collateral_map1_2,
        &invalid_collateral_map1_3,
        &invalid_collateral_map1_4,
        &invalid_collateral_map1_5,
        &invalid_collateral_map1_6,
        &invalid_collateral_map1_7,
    ] {
        require_throw!(update_credit_offer(
            &mut fixture, sam_id, co1_id, None, None, None, None, None, None, Some(map.clone()),
            None
        ));
    }
    // Invalid borrowers map
    for map in [
        &invalid_borrower_map2_1,
        &invalid_borrower_map2_2,
        &invalid_borrower_map2_3,
    ] {
        require_throw!(update_credit_offer(
            &mut fixture, sam_id, co1_id, None, None, None, None, None, None, None,
            Some(map.clone())
        ));
    }

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Able to update a credit offer with valid data
    // Only deposit
    update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(1, core_id)), None, None, None, None,
        None, None, None,
    )
    .unwrap();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, core_id);
        check_eq!(offer.total_balance, 10001);
        check_eq!(offer.current_balance, 10001);
        check_eq!(offer.fee_rate, 100u32);
        check_eq!(offer.max_duration_seconds, 3600u32);
        check_eq!(offer.min_deal_amount, 0);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map1));
        check!(offer.acceptable_borrowers.is_empty());
    }

    expected_balance_sam_core -= 1;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Only update fee rate
    update_credit_offer(
        &mut fixture, sam_id, co1_id, None, Some(101), None, None, None, None, None, None,
    )
    .unwrap();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, core_id);
        check_eq!(offer.total_balance, 10001);
        check_eq!(offer.current_balance, 10001);
        check_eq!(offer.fee_rate, 101u32);
        check_eq!(offer.max_duration_seconds, 3600u32);
        check_eq!(offer.min_deal_amount, 0);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map1));
        check!(offer.acceptable_borrowers.is_empty());
    }

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Withdraw, update fee rate and other data
    let collateral_map1_1 = collateral_map(&[
        (usd_id, price(1, core_id, 2, usd_id)),
        (eur_id, price(1, core_id, 3, eur_id)),
    ]);

    let expected_auto_disable_time =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + days(10));
    update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(-9999, core_id)), Some(10), Some(600),
        Some(100), Some(true), Some(expected_auto_disable_time), Some(collateral_map1_1.clone()),
        Some(borrower_map2.clone()),
    )
    .unwrap();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, core_id);
        check_eq!(offer.total_balance, 2);
        check_eq!(offer.current_balance, 2);
        check_eq!(offer.fee_rate, 10u32);
        check_eq!(offer.max_duration_seconds, 600u32);
        check_eq!(offer.min_deal_amount, 100);
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, expected_auto_disable_time);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map1_1));
        check!(borrowers_eq(&offer.acceptable_borrowers, &borrower_map2));
    }

    expected_balance_sam_core += 9999;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Sam is able to delete his own credit offer
    let released = delete_credit_offer(&mut fixture, sam_id, co1_id).unwrap();

    require_no_object::<CreditOfferObject>(&fixture, co1_id.to_object_id());
    require_object::<CreditOfferObject>(&fixture, co2_id.to_object_id());
    require_object::<CreditOfferObject>(&fixture, co3_id.to_object_id());

    check_eq!(released, Asset::new(2, core_id));

    expected_balance_sam_core += 2;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Unable to update a credit offer that does not exist
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(1, core_id)), None, None, None, None,
        None, None, None
    ));
    // Unable to delete a credit offer that does not exist
    require_throw!(delete_credit_offer(&mut fixture, sam_id, co1_id));
    // Unable to delete a credit offer that is not owned by him
    require_throw!(delete_credit_offer(&mut fixture, sam_id, co2_id));

    require_no_object::<CreditOfferObject>(&fixture, co1_id.to_object_id());
    require_object::<CreditOfferObject>(&fixture, co2_id.to_object_id());
    require_object::<CreditOfferObject>(&fixture, co3_id.to_object_id());

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    {
        // Add Ted to the whitelist and remove Sam
        let mut wop = AccountWhitelistOperation {
            authorizing_account: sam_id,
            account_to_list: ted_id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop.clone()));
        wop.account_to_list = sam_id;
        wop.new_listing = AccountListing::NoListing.value();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Sam is now unable to deposit to the credit offer
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co3_id, Some(Asset::new(1, eur_id)), None, None, None, None,
        None, None, None
    ));

    {
        let offer = fixture.db.get::<CreditOfferObject>(co3_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, eur_id);
        check_eq!(offer.total_balance, 10);
        check_eq!(offer.current_balance, 10);
        check_eq!(offer.fee_rate, 1u32);
        check_eq!(offer.max_duration_seconds, 30u32);
        check_eq!(offer.min_deal_amount, 1);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time3);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map3));
        check!(offer.acceptable_borrowers.is_empty());
    }

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Sam is still able to withdraw from the credit offer
    update_credit_offer(
        &mut fixture, sam_id, co3_id, Some(Asset::new(-1, eur_id)), None, None, None, None,
        None, None, None,
    )
    .unwrap();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co3_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, eur_id);
        check_eq!(offer.total_balance, 9);
        check_eq!(offer.current_balance, 9);
        check_eq!(offer.fee_rate, 1u32);
        check_eq!(offer.max_duration_seconds, 30u32);
        check_eq!(offer.min_deal_amount, 1);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time3);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map3));
        check!(offer.acceptable_borrowers.is_empty());
    }

    expected_balance_sam_eur += 1;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Sam is still able to update other data
    let collateral_map3_1 = collateral_map(&[(core_id, price(2, eur_id, 5, core_id))]);

    update_credit_offer(
        &mut fixture, sam_id, co3_id, None, Some(10), Some(600), Some(100), Some(true),
        Some(disable_time2), Some(collateral_map3_1.clone()), Some(borrower_map2.clone()),
    )
    .unwrap();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co3_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, eur_id);
        check_eq!(offer.total_balance, 9);
        check_eq!(offer.current_balance, 9);
        check_eq!(offer.fee_rate, 10u32);
        check_eq!(offer.max_duration_seconds, 600u32);
        check_eq!(offer.min_deal_amount, 100);
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time2);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map3_1));
        check!(borrowers_eq(&offer.acceptable_borrowers, &borrower_map2));
    }

    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Sam is still able to delete the credit offer
    let released = delete_credit_offer(&mut fixture, sam_id, co3_id).unwrap();
    require_no_object::<CreditOfferObject>(&fixture, co3_id.to_object_id());

    check_eq!(released, Asset::new(9, eur_id));

    expected_balance_sam_eur += 9;
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    // Sam is unable to recreate the credit offer
    require_throw!(create_credit_offer(
        &mut fixture, sam_id, eur_id, 10, 1, 30, 1, false, disable_time3,
        collateral_map3.clone(), borrowers_map(&[]),
    ));
    check_balances(&fixture, &[
        (sam_id, core_id, expected_balance_sam_core),
        (sam_id, usd_id, expected_balance_sam_usd),
        (sam_id, eur_id, expected_balance_sam_eur),
        (ted_id, core_id, expected_balance_ted_core),
        (ted_id, usd_id, expected_balance_ted_usd),
        (ted_id, eur_id, expected_balance_ted_eur),
        (por_id, core_id, 0),
        (por_id, usd_id, 0),
        (por_id, eur_id, 0),
    ]);

    fixture.generate_block();
}

/// `credit_offer_tests/credit_offer_crud_and_proposal_test`.
#[test]
fn credit_offer_crud_and_proposal_test() {
    pass_credit_offer_crud_and_proposal("credit_offer_crud_and_proposal_test", false);
}

/// `credit_offer_tests/credit_offer_crud_and_proposal_test_after_hf2595`:
/// `INVOKE( credit_offer_crud_and_proposal_test )` with `hf2595 = true`.
#[test]
fn credit_offer_crud_and_proposal_test_after_hf2595() {
    pass_credit_offer_crud_and_proposal("credit_offer_crud_and_proposal_test_after_hf2595", true);
}

/// The C++ `check_balances` lambda of `credit_offer_borrow_repay_test`: the
/// expected balance of every account and asset, plus the ids it reads.
struct BorrowRepayBalances {
    ray: AccountId,
    sam: AccountId,
    ted: AccountId,
    por: AccountId,
    core: AssetId,
    usd: AssetId,
    eur: AssetId,
    cny: AssetId,
    ray_core: i64,
    ray_usd: i64,
    ray_eur: i64,
    ray_cny: i64,
    sam_core: i64,
    sam_usd: i64,
    sam_eur: i64,
    sam_cny: i64,
    ted_core: i64,
    ted_usd: i64,
    ted_eur: i64,
    ted_cny: i64,
}

impl BorrowRepayBalances {
    fn check(&self, fixture: &DatabaseFixture) {
        check_eq!(fixture.get_balance(self.ray, self.core), self.ray_core);
        check_eq!(fixture.get_balance(self.ray, self.usd), self.ray_usd);
        check_eq!(fixture.get_balance(self.ray, self.eur), self.ray_eur);
        check_eq!(fixture.get_balance(self.ray, self.cny), self.ray_cny);
        check_eq!(fixture.get_balance(self.sam, self.core), self.sam_core);
        check_eq!(fixture.get_balance(self.sam, self.usd), self.sam_usd);
        check_eq!(fixture.get_balance(self.sam, self.eur), self.sam_eur);
        check_eq!(fixture.get_balance(self.sam, self.cny), self.sam_cny);
        check_eq!(fixture.get_balance(self.ted, self.core), self.ted_core);
        check_eq!(fixture.get_balance(self.ted, self.usd), self.ted_usd);
        check_eq!(fixture.get_balance(self.ted, self.eur), self.ted_eur);
        check_eq!(fixture.get_balance(self.ted, self.cny), self.ted_cny);
        check_eq!(fixture.get_balance(self.por, self.core), 0);
        check_eq!(fixture.get_balance(self.por, self.usd), 0);
        check_eq!(fixture.get_balance(self.por, self.eur), 0);
        check_eq!(fixture.get_balance(self.por, self.cny), 0);
    }
}

/// The field checks of the C++ test on a credit deal.
#[allow(clippy::too_many_arguments)]
fn check_credit_deal(
    fixture: &DatabaseFixture,
    label: &str,
    deal_id: CreditDealId,
    borrower: AccountId,
    offer_id: CreditOfferId,
    offer_owner: AccountId,
    debt_asset: AssetId,
    debt_amount: i64,
    collateral_asset: AssetId,
    collateral_amount: i64,
    fee_rate: u32,
    latest_repay_time: TimePointSec,
) {
    let deal = fixture
        .db
        .get::<CreditDealObject>(deal_id.to_object_id())
        .unwrap();
    check_eq!(deal.borrower, borrower, "{label} borrower");
    check_eq!(deal.offer_id, offer_id, "{label} offer_id");
    check_eq!(deal.offer_owner, offer_owner, "{label} offer_owner");
    check_eq!(deal.debt_asset, debt_asset, "{label} debt_asset");
    check_eq!(deal.debt_amount, debt_amount, "{label} debt_amount");
    check_eq!(deal.collateral_asset, collateral_asset, "{label} collateral_asset");
    check_eq!(deal.collateral_amount, collateral_amount, "{label} collateral_amount");
    check_eq!(deal.fee_rate, fee_rate, "{label} fee_rate");
    check_eq!(deal.latest_repay_time, latest_repay_time, "{label} latest_repay_time");
}

/// `credit_offer_tests/credit_offer_borrow_repay_test`, shared with
/// `credit_offer_borrow_repay_test_after_hf2595` as `INVOKE` shares it.
fn pass_credit_offer_borrow_repay(test_name: &str, hf2595: bool) {
    let mut fixture = fixture_for(test_name, "credit_offer_tests");

    // Pass the hard fork time
    let hardfork_time = if hf2595 {
        hardfork_core_2595_time()
    } else {
        hardfork_core_2362_time()
    };
    fixture
        .generate_blocks_until(hardfork_time, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, ray, sam, ted, por);
    let ray_id = ray.id;
    let sam_id = sam.id;
    let ted_id = ted.id;
    let por_id = por.id;

    let init_amount = INIT_AMOUNT;
    fixture
        .fund(ray_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();
    fixture
        .fund(sam_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();
    fixture
        .fund(ted_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();

    let core_id = AssetId::default();

    let usd_id = create_uia(&mut fixture, "MYUSD", ted_id, IssuerPermissions::WHITE_LIST).unwrap();
    fixture
        .issue_uia(ray_id, Asset::new(init_amount, usd_id))
        .unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, usd_id))
        .unwrap();
    fixture
        .issue_uia(ted_id, Asset::new(init_amount, usd_id))
        .unwrap();

    let eur_id = create_uia(&mut fixture, "MYEUR", sam_id, IssuerPermissions::WHITE_LIST).unwrap();
    fixture
        .issue_uia(ray_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(ted_id, Asset::new(init_amount, eur_id))
        .unwrap();

    let cny_id = fixture.create_user_issued_asset("MYCNY").unwrap();
    fixture
        .issue_uia(ray_id, Asset::new(init_amount, cny_id))
        .unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, cny_id))
        .unwrap();
    fixture
        .issue_uia(ted_id, Asset::new(init_amount, cny_id))
        .unwrap();

    // Make a whitelist USD managed by Ted
    {
        let mut uop = AssetUpdateOperation {
            asset_to_update: usd_id,
            issuer: ted_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        // The whitelist is managed by Ted
        uop.new_options.whitelist_authorities.insert(ted_id);
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(uop));
        fixture.push_transaction().unwrap();

        // Upgrade Ted so that he can manage the whitelist
        fixture.upgrade_to_lifetime_member(ted_id).unwrap();

        // Add Sam and Ray to the whitelist
        let mut wop = AccountWhitelistOperation {
            authorizing_account: ted_id,
            account_to_list: sam_id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop.clone()));
        wop.account_to_list = ray_id;
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Make a whitelist : EUR managed by Sam
    {
        let mut uop = AssetUpdateOperation {
            asset_to_update: eur_id,
            issuer: sam_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        // The whitelist is managed by Sam
        uop.new_options.whitelist_authorities.insert(sam_id);
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(uop));
        fixture.push_transaction().unwrap();

        // Upgrade Sam so that he can manage the whitelist
        fixture.upgrade_to_lifetime_member(sam_id).unwrap();

        // Add Ted to the whitelist
        let wop = AccountWhitelistOperation {
            authorizing_account: sam_id,
            account_to_list: ted_id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    let no_asset_id = AssetId::new(core_id.instance + 100).unwrap();
    require_no_object::<chain_core::asset::AssetObject>(&fixture, no_asset_id.to_object_id());

    let mut balances = BorrowRepayBalances {
        ray: ray_id,
        sam: sam_id,
        ted: ted_id,
        por: por_id,
        core: core_id,
        usd: usd_id,
        eur: eur_id,
        cny: cny_id,
        ray_core: init_amount,
        ray_usd: init_amount,
        ray_eur: init_amount,
        ray_cny: init_amount,
        sam_core: init_amount,
        sam_usd: init_amount,
        sam_eur: init_amount,
        sam_cny: init_amount,
        ted_core: init_amount,
        ted_usd: init_amount,
        ted_eur: init_amount,
        ted_cny: init_amount,
    };

    balances.check(&fixture);

    // Unable to borrow : the credit offer does not exist
    let tmp_co_id = CreditOfferId::default();
    require_throw!(borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        tmp_co_id,
        Asset::new(100, core_id),
        Asset::new(200, usd_id),
    ));

    // create credit offers
    let disable_time1 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + minutes(20), // 20 minutes after init
    );

    let collateral_map1 = collateral_map(&[
        (usd_id, price(1, core_id, 2, usd_id)),
        (eur_id, price(1, core_id, 1, eur_id)),
    ]);

    let co1_id = create_credit_offer(
        &mut fixture,
        sam_id,
        core_id,
        10000,
        30000,
        3600,
        0,
        false,
        disable_time1,
        collateral_map1.clone(),
        borrowers_map(&[]),
    )
    .unwrap();
    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, core_id);
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 10000);
        check_eq!(offer.fee_rate, 30000u32);
        check_eq!(offer.max_duration_seconds, 3600u32);
        check_eq!(offer.min_deal_amount, 0);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map1));
        check!(offer.acceptable_borrowers.is_empty());
    }

    balances.sam_core -= 10000;
    balances.check(&fixture);

    // Unable to borrow : the credit offer is disabled
    require_throw!(borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(100, core_id),
        Asset::new(200, usd_id),
    ));

    // Enable the offer
    update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, None, None, Some(true), None, None, None,
    )
    .unwrap();

    check!(fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap().enabled);

    // Now able to borrow
    let cd11_id = borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(100, core_id),
        Asset::new(200, usd_id),
    )
    .unwrap();
    let expected_repay_time11 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(3600)); // 60 minutes after init

    check_credit_deal(
        &fixture, "cd11", cd11_id, ray_id, co1_id, sam_id, core_id, 100, usd_id, 200, 30000,
        expected_repay_time11,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9900);
    }

    balances.ray_core += 100;
    balances.ray_usd -= 200;
    balances.check(&fixture);

    // Unable to delete the credit offer : there exists unpaid debt
    require_throw!(delete_credit_offer(&mut fixture, sam_id, co1_id));
    // Unable to withdraw more than balance available
    require_throw!(update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(-9901, core_id)), None, None, None,
        None, None, None, None
    ));

    // Unable to borrow : asset type mismatch
    require_throw!(borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(100, cny_id),
        Asset::new(200, usd_id),
    ));
    // Unable to borrow : zero or negative amount
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(0, core_id), Asset::new(200, usd_id)
    ));
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(-1, core_id), Asset::new(200, usd_id)
    ));
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(1, core_id), Asset::new(0, usd_id)
    ));
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(1, core_id), Asset::new(-1, usd_id)
    ));

    // Set a minimum deal amount
    update_credit_offer(
        &mut fixture, sam_id, co1_id, None, None, None, Some(100), None, None, None, None,
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap().min_deal_amount, 100);

    // Unable to borrow : amount too small
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(99, core_id), Asset::new(200, usd_id)
    ));
    // Unable to borrow : collateral amount too small
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(100, core_id), Asset::new(199, usd_id)
    ));
    // Unable to borrow : collateral not acceptable
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(100, core_id), Asset::new(200, cny_id)
    ));
    // Unable to borrow : account not authorized by debt asset
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co1_id, Asset::new(100, core_id), Asset::new(200, usd_id)
    ));
    // Unable to borrow : account not authorized by collateral asset
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(100, core_id), Asset::new(200, eur_id)
    ));
    // Unable to borrow : insufficient balance in credit offer
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(9901, core_id), Asset::new(20000, usd_id)
    ));
    // Unable to borrow : insufficient account balance
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(100, core_id), Asset::new(init_amount, usd_id)
    ));

    // Unable to borrow : maximum acceptable fee rate too low
    let ok_fee_rate = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap().fee_rate;
    let low_fee_rate = ok_fee_rate - 1;
    require_throw!(borrow_from_credit_offer_with(
        &mut fixture, ray_id, co1_id, Asset::new(100, core_id), Asset::new(200, usd_id),
        low_fee_rate, 0, None
    ));

    // Unable to borrow : minimum acceptable duration too long
    let ok_duration = fixture
        .db
        .get::<CreditOfferObject>(co1_id.to_object_id())
        .unwrap()
        .max_duration_seconds;
    let long_duration = ok_duration + 1;
    require_throw!(borrow_from_credit_offer_with(
        &mut fixture, ray_id, co1_id, Asset::new(100, core_id), Asset::new(200, usd_id),
        ok_fee_rate, long_duration, None
    ));

    // Able to borrow the same amount with the same collateral
    let cd12_id = borrow_from_credit_offer_with(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(100, core_id),
        Asset::new(200, usd_id),
        ok_fee_rate,
        ok_duration,
        None,
    )
    .unwrap();
    let expected_repay_time12 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(3600)); // 60 minutes after init

    check_credit_deal(
        &fixture, "cd12", cd12_id, ray_id, co1_id, sam_id, core_id, 100, usd_id, 200, 30000,
        expected_repay_time12,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9800);
    }

    balances.ray_core += 100;
    balances.ray_usd -= 200;
    balances.check(&fixture);

    // Time goes by
    fixture
        .generate_blocks_until(
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + minutes(5)),
            true,
            SKIP_ALL,
        )
        .unwrap(); // now is 5 minutes after init
    fixture.set_expiration();

    // Able to borrow the same amount with more collateral
    let cd13_id = borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(100, core_id),
        Asset::new(499, usd_id),
    )
    .unwrap();
    let expected_repay_time13 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(3600)); // 65 minutes after init

    check_credit_deal(
        &fixture, "cd13", cd13_id, ray_id, co1_id, sam_id, core_id, 100, usd_id, 499, 30000,
        expected_repay_time13,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9700);
    }

    balances.ray_core += 100;
    balances.ray_usd -= 499;
    balances.check(&fixture);

    // The offer changes
    let mut collateral_map1_new = collateral_map1.clone();
    collateral_map1_new.insert(cny_id, price(1, core_id, 1, cny_id));
    check!(collateral_map1 != collateral_map1_new);

    let borrower_map1 = borrowers_map(&[(ted_id, 300)]);

    update_credit_offer(
        &mut fixture, sam_id, co1_id, None, Some(500), Some(600), Some(0), None, None,
        Some(collateral_map1_new.clone()), Some(borrower_map1.clone()),
    )
    .unwrap();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, core_id);
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9700);
        check_eq!(offer.fee_rate, 500u32);
        check_eq!(offer.max_duration_seconds, 600u32);
        check_eq!(offer.min_deal_amount, 0);
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map1_new));
        check!(borrowers_eq(&offer.acceptable_borrowers, &borrower_map1));
    }

    // Existing credit deals are unchanged
    check_credit_deal(
        &fixture, "cd11", cd11_id, ray_id, co1_id, sam_id, core_id, 100, usd_id, 200, 30000,
        expected_repay_time11,
    );

    // Ted is now able to borrow with CNY
    let cd14_id = borrow_from_credit_offer(
        &mut fixture,
        ted_id,
        co1_id,
        Asset::new(200, core_id),
        Asset::new(200, cny_id),
    )
    .unwrap();
    let expected_repay_time14 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(600)); // 15 minutes after init

    check_credit_deal(
        &fixture, "cd14", cd14_id, ted_id, co1_id, sam_id, core_id, 200, cny_id, 200, 500,
        expected_repay_time14,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9500);
    }

    balances.ted_core += 200;
    balances.ted_cny -= 200;
    balances.check(&fixture);

    // Ray is now unable to borrow
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co1_id, Asset::new(200, core_id), Asset::new(200, cny_id)
    ));
    // Ted is now unable to borrow same amount again because it would exceed the limit
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co1_id, Asset::new(200, core_id), Asset::new(200, cny_id)
    ));

    // Ted is able to borrow less with CNY
    let cd15_id = borrow_from_credit_offer(
        &mut fixture,
        ted_id,
        co1_id,
        Asset::new(50, core_id),
        Asset::new(100, cny_id),
    )
    .unwrap();
    let expected_repay_time15 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(600)); // 15 minutes after init

    check_credit_deal(
        &fixture, "cd15", cd15_id, ted_id, co1_id, sam_id, core_id, 50, cny_id, 100, 500,
        expected_repay_time15,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9450);
    }

    balances.ted_core += 50;
    balances.ted_cny -= 100;
    balances.check(&fixture);

    // Time goes by
    fixture
        .generate_blocks_until(
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + minutes(3)),
            true,
            SKIP_ALL,
        )
        .unwrap(); // now is 8 minutes after init
    fixture.set_expiration();

    // Sam withdraw most of funds from the credit offer
    update_credit_offer(
        &mut fixture, sam_id, co1_id, Some(Asset::new(-9410, core_id)), None, None, None,
        None, None, None, None,
    )
    .unwrap();
    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 590);
        check_eq!(offer.current_balance, 40);
    }

    balances.sam_core += 9410;
    balances.check(&fixture);

    // Ted is unable to borrow with EUR because Sam is not authorized by EUR asset
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co1_id, Asset::new(40, core_id), Asset::new(499, eur_id)
    ));

    {
        // Add Sam to the whitelist of EUR
        let wop = AccountWhitelistOperation {
            authorizing_account: sam_id,
            account_to_list: sam_id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Now Ted is able to borrow 40 CORE with EUR
    let cd16_id = borrow_from_credit_offer(
        &mut fixture,
        ted_id,
        co1_id,
        Asset::new(40, core_id),
        Asset::new(499, eur_id),
    )
    .unwrap();
    let expected_repay_time16 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(600)); // 18 minutes after init

    check_credit_deal(
        &fixture, "cd16", cd16_id, ted_id, co1_id, sam_id, core_id, 40, eur_id, 499, 500,
        expected_repay_time16,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 590);
        check_eq!(offer.current_balance, 0);
    }

    balances.ted_core += 40;
    balances.ted_eur -= 499;
    balances.check(&fixture);

    // Ted is unable to borrow 1 more CORE with EUR
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co1_id, Asset::new(1, core_id), Asset::new(500, eur_id)
    ));

    // Time goes by
    fixture
        .generate_blocks_until(
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + minutes(4)),
            true,
            SKIP_ALL,
        )
        .unwrap(); // now is 12 minutes after init
    fixture.set_expiration();

    // Unable to repay : zero or negative amount
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(0, core_id), Asset::new(1, core_id)
    ));
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(-1, core_id), Asset::new(1, core_id)
    ));
    // Note: credit fee is allowed to be zero
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, core_id), Asset::new(-1, core_id)
    ));

    // Unable to repay : asset type mismatch
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, core_id), Asset::new(1, usd_id)
    ));
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, usd_id), Asset::new(1, usd_id)
    ));
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, usd_id), Asset::new(1, core_id)
    ));

    // Unable to repay : credit deal does not belong to the account
    require_throw!(repay_credit_deal(
        &mut fixture, ted_id, cd13_id, Asset::new(1, core_id), Asset::new(1, core_id)
    ));

    // Ray partially repays
    let mut result = repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, core_id), Asset::new(1, core_id),
    )
    .unwrap();
    require!(result.received.is_some());
    require_eq!(result.received.as_ref().unwrap().len(), 1usize);
    let collateral_released = result.received.as_ref().unwrap()[0];

    check_eq!(collateral_released, Asset::new(4, usd_id)); // round_down(499/100)

    require!(result.updated_objects.is_some());
    check_eq!(result.updated_objects.as_ref().unwrap().len(), 2usize);
    let expected: ObjectIdSet = [co1_id.to_object_id(), cd13_id.to_object_id()].into_iter().collect();
    check_eq!(result.updated_objects.as_ref().unwrap(), &expected);

    check!(result.removed_objects.is_none());

    require!(result.impacted_accounts.is_some());
    check_eq!(result.impacted_accounts.as_ref().unwrap().len(), 1usize);
    let expected: FlatSet<AccountId> = [sam_id].into_iter().collect();
    check_eq!(result.impacted_accounts.as_ref().unwrap(), &expected);

    check_credit_deal(
        &fixture, "cd13 after repay 1", cd13_id, ray_id, co1_id, sam_id, core_id, 99, usd_id, 495,
        30000, expected_repay_time13,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 591);
        check_eq!(offer.current_balance, 2);
    }

    balances.ray_core -= 2;
    balances.ray_usd += 4;
    balances.check(&fixture);

    // Ted is able to borrow 2 CORE with EUR
    let cd17_id = borrow_from_credit_offer(
        &mut fixture,
        ted_id,
        co1_id,
        Asset::new(2, core_id),
        Asset::new(49, eur_id),
    )
    .unwrap();
    let expected_repay_time17 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(600)); // 22 minutes after init

    check_credit_deal(
        &fixture, "cd17", cd17_id, ted_id, co1_id, sam_id, core_id, 2, eur_id, 49, 500,
        expected_repay_time17,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 591);
        check_eq!(offer.current_balance, 0);
    }

    balances.ted_core += 2;
    balances.ted_eur -= 49;
    balances.check(&fixture);

    // Ray partially repays with more fee than required
    result = repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, core_id), Asset::new(2, core_id),
    )
    .unwrap();
    require!(result.received.is_some());
    require_eq!(result.received.as_ref().unwrap().len(), 1usize);
    let collateral_released = result.received.as_ref().unwrap()[0];

    check_eq!(collateral_released, Asset::new(5, usd_id)); // round_down(495/99)

    require!(result.updated_objects.is_some());
    check_eq!(result.updated_objects.as_ref().unwrap().len(), 2usize);
    let expected: ObjectIdSet = [co1_id.to_object_id(), cd13_id.to_object_id()].into_iter().collect();
    check_eq!(result.updated_objects.as_ref().unwrap(), &expected);

    check!(result.removed_objects.is_none());

    require!(result.impacted_accounts.is_some());
    check_eq!(result.impacted_accounts.as_ref().unwrap().len(), 1usize);
    let expected: FlatSet<AccountId> = [sam_id].into_iter().collect();
    check_eq!(result.impacted_accounts.as_ref().unwrap(), &expected);

    check_credit_deal(
        &fixture, "cd13 after repay 2", cd13_id, ray_id, co1_id, sam_id, core_id, 98, usd_id, 490,
        30000, expected_repay_time13,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 593);
        check_eq!(offer.current_balance, 3);
    }

    balances.ray_core -= 3;
    balances.ray_usd += 5;
    balances.check(&fixture);

    // Unable to repay : amount too big
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(99, core_id), Asset::new(5, core_id)
    ));
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd12_id, Asset::new(101, core_id), Asset::new(5, core_id)
    ));
    // Unable to repay : insufficient credit fee : fee rate = 3%
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(98, core_id), Asset::new(2, core_id)
    ));
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd12_id, Asset::new(100, core_id), Asset::new(2, core_id)
    ));

    // Fully repays
    result = repay_credit_deal(
        &mut fixture, ray_id, cd12_id, Asset::new(100, core_id), Asset::new(3, core_id),
    )
    .unwrap();
    require!(result.received.is_some());
    require_eq!(result.received.as_ref().unwrap().len(), 1usize);
    let collateral_released = result.received.as_ref().unwrap()[0];

    check_eq!(collateral_released, Asset::new(200, usd_id));

    require!(result.updated_objects.is_some());
    require_eq!(result.updated_objects.as_ref().unwrap().len(), 1usize);
    check_eq!(result.updated_objects.as_ref().unwrap().as_slice()[0], co1_id.to_object_id());

    require!(result.removed_objects.is_some());
    require_eq!(result.removed_objects.as_ref().unwrap().len(), 1usize);
    check_eq!(result.removed_objects.as_ref().unwrap().as_slice()[0], cd12_id.to_object_id());

    require!(result.impacted_accounts.is_some());
    check_eq!(result.impacted_accounts.as_ref().unwrap().len(), 1usize);
    let expected: FlatSet<AccountId> = [sam_id].into_iter().collect();
    check_eq!(result.impacted_accounts.as_ref().unwrap(), &expected);

    require_no_object::<CreditDealObject>(&fixture, cd12_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 596);
        check_eq!(offer.current_balance, 106);
    }

    balances.ray_core -= 103;
    balances.ray_usd += 200;
    balances.check(&fixture);

    // Unable to repay : credit deal does not exist
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd12_id, Asset::new(100, core_id), Asset::new(3, core_id)
    ));

    // Create another credit offer
    let disable_time2 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + minutes(20), // 32 minites after init
    );

    let collateral_map2 = collateral_map(&[
        (cny_id, price(10, usd_id, 12, cny_id)),
        (eur_id, price(10, usd_id, 10, eur_id)),
    ]);
    let co2_id = create_credit_offer(
        &mut fixture,
        sam_id,
        usd_id,
        10000,
        70000,
        1800,
        0,
        true,
        disable_time2,
        collateral_map2.clone(),
        borrowers_map(&[]),
    )
    .unwrap();
    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.owner_account, sam_id);
        check_eq!(offer.asset_type, usd_id);
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 10000);
        check_eq!(offer.fee_rate, 70000u32);
        check_eq!(offer.max_duration_seconds, 1800u32);
        check_eq!(offer.min_deal_amount, 0);
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time2);
        check!(collateral_eq(&offer.acceptable_collateral, &collateral_map2));
        check!(offer.acceptable_borrowers.is_empty());
    }

    balances.sam_usd -= 10000;
    balances.check(&fixture);

    // Ray borrows from the new credit offer
    let cd21_id = borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        co2_id,
        Asset::new(1000, usd_id),
        Asset::new(1200, cny_id),
    )
    .unwrap();
    let expected_repay_time21 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(1800)); // 42 minutes after init

    check_credit_deal(
        &fixture, "cd21", cd21_id, ray_id, co2_id, sam_id, usd_id, 1000, cny_id, 1200, 70000,
        expected_repay_time21,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 9000);
    }

    balances.ray_usd += 1000;
    balances.ray_cny -= 1200;
    balances.check(&fixture);

    // Ray repays
    result = repay_credit_deal(
        &mut fixture, ray_id, cd21_id, Asset::new(100, usd_id), Asset::new(7, usd_id),
    )
    .unwrap();
    require!(result.received.is_some());
    require_eq!(result.received.as_ref().unwrap().len(), 1usize);
    let collateral_released = result.received.as_ref().unwrap()[0];

    check_eq!(collateral_released, Asset::new(120, cny_id));

    require!(result.updated_objects.is_some());
    check_eq!(result.updated_objects.as_ref().unwrap().len(), 2usize);
    let expected: ObjectIdSet = [co2_id.to_object_id(), cd21_id.to_object_id()].into_iter().collect();
    check_eq!(result.updated_objects.as_ref().unwrap(), &expected);

    check!(result.removed_objects.is_none());

    require!(result.impacted_accounts.is_some());
    check_eq!(result.impacted_accounts.as_ref().unwrap().len(), 1usize);
    let expected: FlatSet<AccountId> = [sam_id].into_iter().collect();
    check_eq!(result.impacted_accounts.as_ref().unwrap(), &expected);

    check_credit_deal(
        &fixture, "cd21", cd21_id, ray_id, co2_id, sam_id, usd_id, 900, cny_id, 1080, 70000,
        expected_repay_time21,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10007);
        check_eq!(offer.current_balance, 9107);
    }

    balances.ray_usd -= 107;
    balances.ray_cny += 120;
    balances.check(&fixture);

    {
        // Remove Ray from the whitelist of USD
        let wop = AccountWhitelistOperation {
            authorizing_account: ted_id,
            account_to_list: ray_id,
            new_listing: AccountListing::NoListing.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Ray is no longer able to borrow from co2
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ray_id, co2_id, Asset::new(1000, usd_id), Asset::new(1200, cny_id)
    ));

    // Ray is unable to repay the deal with USD
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd21_id, Asset::new(100, usd_id), Asset::new(7, usd_id)
    ));

    // Ray is still able to repay another deal with CORE to get USD
    result = repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(1, core_id), Asset::new(1, core_id),
    )
    .unwrap();
    require!(result.received.is_some());
    require_eq!(result.received.as_ref().unwrap().len(), 1usize);
    let collateral_released = result.received.as_ref().unwrap()[0];

    check_eq!(collateral_released, Asset::new(5, usd_id)); // round_down(490/98)

    require!(result.updated_objects.is_some());
    check_eq!(result.updated_objects.as_ref().unwrap().len(), 2usize);
    let expected: ObjectIdSet = [co1_id.to_object_id(), cd13_id.to_object_id()].into_iter().collect();
    check_eq!(result.updated_objects.as_ref().unwrap(), &expected);

    check!(result.removed_objects.is_none());

    require!(result.impacted_accounts.is_some());
    check_eq!(result.impacted_accounts.as_ref().unwrap().len(), 1usize);
    let expected: FlatSet<AccountId> = [sam_id].into_iter().collect();
    check_eq!(result.impacted_accounts.as_ref().unwrap(), &expected);

    check_credit_deal(
        &fixture, "cd13 after repay 3", cd13_id, ray_id, co1_id, sam_id, core_id, 97, usd_id, 485,
        30000, expected_repay_time13,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 597);
        check_eq!(offer.current_balance, 108);
    }

    balances.ray_core -= 2;
    balances.ray_usd += 5;
    balances.check(&fixture);

    // Ray transfer most of CORE to Sam
    let to_transfer = balances.ray_core - 10;
    fixture
        .transfer(ray_id, sam_id, Asset::new(to_transfer, core_id))
        .unwrap();

    balances.sam_core += to_transfer;
    balances.ray_core = 10;
    balances.check(&fixture);

    // Unable to repay : insufficient account balance
    require_throw!(repay_credit_deal(
        &mut fixture, ray_id, cd13_id, Asset::new(10, core_id), Asset::new(1, core_id)
    ));

    // Time goes by
    fixture
        .generate_blocks_until(
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + minutes(1)),
            true,
            SKIP_ALL,
        )
        .unwrap(); // now is 13 minutes after init
    fixture.set_expiration();

    // Ted is unable to borrow from co2 : Ted is not authorized by USD
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co2_id, Asset::new(1000, usd_id), Asset::new(1100, eur_id)
    ));

    {
        // Add Ted to the whitelist of USD
        let wop = AccountWhitelistOperation {
            authorizing_account: ted_id,
            account_to_list: ted_id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Ted borrows from the new credit offer
    let cd22_id = borrow_from_credit_offer(
        &mut fixture,
        ted_id,
        co2_id,
        Asset::new(1000, usd_id),
        Asset::new(1100, eur_id),
    )
    .unwrap();
    let expected_repay_time22 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(1800)); // 43 minutes after init

    check_credit_deal(
        &fixture, "cd22", cd22_id, ted_id, co2_id, sam_id, usd_id, 1000, eur_id, 1100, 70000,
        expected_repay_time22,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10007);
        check_eq!(offer.current_balance, 8107);
    }

    balances.ted_usd += 1000;
    balances.ted_eur -= 1100;
    balances.check(&fixture);

    // Ted repays
    result = repay_credit_deal(
        &mut fixture, ted_id, cd22_id, Asset::new(200, usd_id), Asset::new(15, usd_id),
    )
    .unwrap();
    require!(result.received.is_some());
    require_eq!(result.received.as_ref().unwrap().len(), 1usize);
    let collateral_released = result.received.as_ref().unwrap()[0];

    check_eq!(collateral_released, Asset::new(220, eur_id));

    require!(result.updated_objects.is_some());
    check_eq!(result.updated_objects.as_ref().unwrap().len(), 2usize);
    let expected: ObjectIdSet = [co2_id.to_object_id(), cd22_id.to_object_id()].into_iter().collect();
    check_eq!(result.updated_objects.as_ref().unwrap(), &expected);

    check!(result.removed_objects.is_none());

    require!(result.impacted_accounts.is_some());
    check_eq!(result.impacted_accounts.as_ref().unwrap().len(), 1usize);
    let expected: FlatSet<AccountId> = [sam_id].into_iter().collect();
    check_eq!(result.impacted_accounts.as_ref().unwrap(), &expected);

    check_credit_deal(
        &fixture, "cd22", cd22_id, ted_id, co2_id, sam_id, usd_id, 800, eur_id, 880, 70000,
        expected_repay_time22,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10022);
        check_eq!(offer.current_balance, 8322);
    }

    balances.ted_usd -= 215;
    balances.ted_eur += 220;
    balances.check(&fixture);

    {
        // Remove Sam from the whitelist of USD
        let wop = AccountWhitelistOperation {
            authorizing_account: ted_id,
            account_to_list: sam_id,
            new_listing: AccountListing::NoListing.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Ted is unable to borrow from co2 : credit offer owner Sam is now not authorized by USD
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co2_id, Asset::new(1000, usd_id), Asset::new(1100, eur_id)
    ));

    // Ted is unable to repay the co2 deal : credit offer owner Sam is now not authorized by USD
    require_throw!(repay_credit_deal(
        &mut fixture, ted_id, cd22_id, Asset::new(200, usd_id), Asset::new(15, usd_id)
    ));

    // ===== Time table =========
    // ... (kept as comments)

    // Time goes by
    fixture
        .generate_blocks_until(expected_repay_time14, true, SKIP_ALL)
        .unwrap(); // now is 15 minutes after init
    fixture.set_expiration();

    // Expiration
    require_no_object::<CreditDealObject>(&fixture, cd14_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd15_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 347); // 597 - 200 - 50
        check_eq!(offer.current_balance, 108); // unchanged
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
    }

    balances.sam_cny += 200; // cd14
    balances.sam_cny += 100; // cd15
    balances.check(&fixture);

    require_object::<CreditDealObject>(&fixture, cd16_id.to_object_id());
    check_credit_deal(
        &fixture, "cd16", cd16_id, ted_id, co1_id, sam_id, core_id, 40, eur_id, 499, 500,
        expected_repay_time16,
    );

    // Time goes by
    fixture
        .generate_blocks_until(expected_repay_time16, true, SKIP_ALL)
        .unwrap(); // now is 18 minutes after init
    fixture.set_expiration();

    // Expiration
    require_no_object::<CreditDealObject>(&fixture, cd16_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 307); // 347  - 40
        check_eq!(offer.current_balance, 108); // unchanged
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
    }

    balances.sam_eur += 499; // cd16
    balances.check(&fixture);

    require_object::<CreditDealObject>(&fixture, cd17_id.to_object_id());
    check_credit_deal(
        &fixture, "cd17", cd17_id, ted_id, co1_id, sam_id, core_id, 2, eur_id, 49, 500,
        expected_repay_time17,
    );

    // Ted borrows more
    let cd18_id = borrow_from_credit_offer(
        &mut fixture,
        ted_id,
        co1_id,
        Asset::new(10, core_id),
        Asset::new(30, eur_id),
    )
    .unwrap();
    let expected_repay_time18 =
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + seconds(600)); // 28 minutes after init

    check_credit_deal(
        &fixture, "cd18", cd18_id, ted_id, co1_id, sam_id, core_id, 10, eur_id, 30, 500,
        expected_repay_time18,
    );

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 307);
        check_eq!(offer.current_balance, 98);
    }

    balances.ted_core += 10;
    balances.ted_eur -= 30;
    balances.check(&fixture);

    // ===== Time table =========
    // ... comments

    // Time goes by
    fixture
        .generate_blocks_until(disable_time1, true, SKIP_ALL)
        .unwrap(); // now is 20 minutes after init
    fixture.set_expiration();

    // Expiration
    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 307);
        check_eq!(offer.current_balance, 98);
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
    }

    // Unable to borrow from co1
    require_throw!(borrow_from_credit_offer(
        &mut fixture, ted_id, co1_id, Asset::new(10, core_id), Asset::new(30, eur_id)
    ));

    require_object::<CreditDealObject>(&fixture, cd17_id.to_object_id());
    check_credit_deal(
        &fixture, "cd17", cd17_id, ted_id, co1_id, sam_id, core_id, 2, eur_id, 49, 500,
        expected_repay_time17,
    );

    // Time goes by
    fixture
        .generate_blocks_until(expected_repay_time17, true, SKIP_ALL)
        .unwrap(); // now is 22 minutes after init
    fixture.set_expiration();

    // Expiration
    require_no_object::<CreditDealObject>(&fixture, cd17_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 305); // 307  - 2
        check_eq!(offer.current_balance, 98); // unchanged
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time1);
    }

    balances.sam_eur += 49; // cd17
    balances.check(&fixture);

    require_object::<CreditDealObject>(&fixture, cd18_id.to_object_id());
    check_credit_deal(
        &fixture, "cd18", cd18_id, ted_id, co1_id, sam_id, core_id, 10, eur_id, 30, 500,
        expected_repay_time18,
    );

    // Time goes by
    fixture
        .generate_blocks_until(expected_repay_time18, true, SKIP_ALL)
        .unwrap(); // now is 28 minutes after init
    fixture.set_expiration();

    // Expiration
    require_no_object::<CreditDealObject>(&fixture, cd18_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 295); // 305  - 10
        check_eq!(offer.current_balance, 98); // unchanged
    }

    balances.sam_eur += 30; // cd18
    balances.check(&fixture);

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check!(offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time2);
    }

    // ===== Time table =========
    // ...

    // Time goes by
    fixture
        .generate_blocks_until(disable_time2, true, SKIP_ALL)
        .unwrap(); // now is 32 minutes after init
    fixture.set_expiration();

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check!(!offer.enabled);
        check_eq!(offer.auto_disable_time, disable_time2);
    }

    require_object::<CreditDealObject>(&fixture, cd21_id.to_object_id());
    check_credit_deal(
        &fixture, "cd21", cd21_id, ray_id, co2_id, sam_id, usd_id, 900, cny_id, 1080, 70000,
        expected_repay_time21,
    );

    // Time goes by
    fixture
        .generate_blocks_until(expected_repay_time21, true, SKIP_ALL)
        .unwrap(); // now is 42 minutes after init
    fixture.set_expiration();

    // Expiration
    require_no_object::<CreditDealObject>(&fixture, cd21_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 9122); // 10022 - 900
        check_eq!(offer.current_balance, 8322); // unchanged
    }

    balances.sam_cny += 1080; // cd21
    balances.check(&fixture);

    check_credit_deal(
        &fixture, "cd22", cd22_id, ted_id, co2_id, sam_id, usd_id, 800, eur_id, 880, 70000,
        expected_repay_time22,
    );

    {
        // Remove Sam from the whitelist of EUR
        let wop = AccountWhitelistOperation {
            authorizing_account: sam_id,
            account_to_list: sam_id,
            new_listing: AccountListing::NoListing.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Time goes by
    fixture
        .generate_blocks_until(expected_repay_time22, true, SKIP_ALL)
        .unwrap(); // now is 43 minutes after init
    fixture.set_expiration();

    // Expiration
    require_no_object::<CreditDealObject>(&fixture, cd22_id.to_object_id());

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 8322); // 9122 - 800
        check_eq!(offer.current_balance, 8322); // unchanged
    }

    // Funds go to account balance ignoring asset authorization
    balances.sam_eur += 880; // cd22
    balances.check(&fixture);

    // Sam delete credit offer
    delete_credit_offer(&mut fixture, sam_id, co2_id).unwrap();

    require_object::<CreditOfferObject>(&fixture, co1_id.to_object_id());
    require_no_object::<CreditOfferObject>(&fixture, co2_id.to_object_id());

    balances.sam_usd += 8322;
    balances.check(&fixture);

    fixture.generate_block();
}

/// `credit_offer_tests/credit_offer_borrow_repay_test`.
#[test]
fn credit_offer_borrow_repay_test() {
    pass_credit_offer_borrow_repay("credit_offer_borrow_repay_test", false);
}

/// `credit_offer_tests/credit_offer_borrow_repay_test_after_hf2595`:
/// `INVOKE( credit_offer_borrow_repay_test )` with `hf2595 = true`.
#[test]
fn credit_offer_borrow_repay_test_after_hf2595() {
    pass_credit_offer_borrow_repay("credit_offer_borrow_repay_test_after_hf2595", true);
}

/// Start the `account_history` plugin on the fixture's application, as the
/// C++ fixture's application always loads it.
///
/// The plugin registers its indices in the fixture's database, which the
/// application lends while the plugin initializes (the same swap as
/// [`AppFixture::with_app`]).
fn start_account_history(app_fixture: &mut AppFixture) {
    let app = &app_fixture.app;
    app.add_available_plugin(Box::new(AccountHistoryPlugin::new(app)));
    app.enable_plugin("account_history").unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
}

/// Feed one applied block to the `account_history` plugin.
///
/// The C++ plugin reads the applied operations during the `applied_block`
/// signal; chain-core has no signal and keeps the block's operations in
/// [`chain_core::database::Database::get_last_applied_operations`], so the
/// plugin is driven after the block instead.
fn apply_block_to_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
    block: &SignedBlock,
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

/// `generate_blocks( timestamp, miss_intermediate_blocks = true, skip = ~0 )`
/// followed by the plugin's applied-block processing.
fn generate_until_with_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
    timestamp: TimePointSec,
) {
    generate_block_with_history(fixture, app);
    let slots_to_miss = fixture.db.get_slot_at_time(timestamp).unwrap();
    if slots_to_miss <= 1 {
        return;
    }
    let slots_to_miss = slots_to_miss - 1;
    let key = fixture.init_account_priv_key.clone();
    let block = fixture.generate_block_with(SKIP_ALL, &key, slots_to_miss);
    apply_block_to_history(fixture, app, &block);
}

/// `history_api::get_relative_account_history( account, stop, limit, start )`
/// as the C++ queries the account history index (`libraries/app/api.cpp`):
/// walk `by_seq` down from `upper_bound( (account, start) )` while not below
/// `lower_bound( (account, stop) )`, newest first.
///
/// `app-core`'s port of the same method starts the walk one entry lower (an
/// exclusive range), dropping the newest operation. `app-core` is outside this
/// migration task's scope, so the test reads the same index with the C++
/// bounds; the discrepancy is documented in the module doc.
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
        // `upper_bound( (account, start) )` down to `lower_bound( (account, stop) )`.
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
            // The C++ do-while pushes the entry at the stop bound too.
            if key.1 <= stop || result.len() >= limit as usize {
                break;
            }
        }
    }
    result
}

/// `credit_offer_tests/credit_deal_auto_repay_test`: when credit deals expire,
/// the automatic repayment types decide how much is repaid from the borrower's
/// balance before the collateral goes to the offer owner.
#[test]
fn credit_deal_auto_repay_test() {
    let mut app_fixture = AppFixture::for_test("credit_deal_auto_repay_test", "credit_offer_tests");
    start_account_history(&mut app_fixture);
    let mut fixture = &mut app_fixture.fixture;
    let app = &app_fixture.app;

    // Pass the hard fork time
    generate_until_with_history(fixture, app, hardfork_core_2595_time());
    fixture.set_expiration();

    actors!(fixture, ray, sam, ted, por, np1, np2, np3, np4, np5);
    let ray_id = ray.id;
    let sam_id = sam.id;
    let ted_id = ted.id;
    let por_id = por.id;
    let np1_id = np1.id;
    let np2_id = np2.id;
    let np3_id = np3.id;
    let np4_id = np4.id;
    let np5_id = np5.id;

    let init_amount = INIT_AMOUNT;
    fixture
        .fund(por_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();
    fixture
        .fund(np4_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();
    fixture
        .fund(np5_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();

    let core_id = AssetId::default();

    let usd_id = create_uia(&mut fixture, "MYUSD", ted_id, IssuerPermissions::WHITE_LIST).unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, usd_id))
        .unwrap();

    let eur_id = create_uia(&mut fixture, "MYEUR", sam_id, IssuerPermissions::WHITE_LIST).unwrap();
    fixture
        .issue_uia(ray_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(np1_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(np2_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(np3_id, Asset::new(init_amount, eur_id))
        .unwrap();

    let jpy_id = create_uia(&mut fixture, "MYJPY", ted_id, IssuerPermissions::WHITE_LIST).unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount * 1000, jpy_id))
        .unwrap();

    check_eq!(fixture.get_balance(sam_id, core_id), 0);
    check_eq!(fixture.get_balance(sam_id, usd_id), init_amount);
    check_eq!(fixture.get_balance(sam_id, eur_id), 0);
    check_eq!(fixture.get_balance(sam_id, jpy_id), init_amount * 1000);

    // create a credit offer
    let disable_time1 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + minutes(20), // 20 minutes after init
    );

    let collateral_map1 = collateral_map(&[
        (core_id, price(19, usd_id, 23, core_id)),
        (eur_id, price(19, usd_id, 17, eur_id)),
    ]);

    let co1_id = create_credit_offer(
        &mut fixture,
        sam_id,
        usd_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time1,
        collateral_map1,
        borrowers_map(&[]),
    )
    .unwrap();

    // create another credit offer with a very high fee rate
    let collateral_map2 = collateral_map(&[(core_id, price(init_amount, jpy_id, 1, core_id))]);

    let co2_id = create_credit_offer(
        &mut fixture,
        sam_id,
        jpy_id,
        init_amount * 1000,
        4000 * 1_000_000,
        3600,
        0,
        true,
        disable_time1,
        collateral_map2,
        borrowers_map(&[]),
    )
    .unwrap();

    check_eq!(fixture.get_balance(sam_id, core_id), 0);
    check_eq!(fixture.get_balance(sam_id, usd_id), init_amount - 10000);
    check_eq!(fixture.get_balance(sam_id, eur_id), 0);
    check_eq!(fixture.get_balance(sam_id, jpy_id), 0);

    // Unable to accept offer with an invalid auto-repayment type
    require_throw!(borrow_from_credit_offer_with(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(3)
    ));
    // Unable to accept offer with a proposal with an invalid auto-repayment type
    let accop = make_credit_offer_accept_op(
        ray_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(3),
    );
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditOfferAccept(accop),
        TEMP_ACCOUNT
    ));

    // Able to accept offer with a valid auto-repayment type
    let cd11_id = borrow_from_credit_offer_with(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(2),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd11_id.to_object_id()).unwrap().auto_repay, 2u8);

    // Unable to update the deal with an invalid auto-repayment type
    require_throw!(update_credit_deal(&mut fixture, ray_id, cd11_id, 3));
    // Unable to propose an update with an invalid auto-repayment type
    let updop = make_credit_deal_update_op(ray_id, cd11_id, 3);
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditDealUpdate(updop),
        TEMP_ACCOUNT
    ));

    // Unable to update the deal if nothing would change
    require_throw!(update_credit_deal(&mut fixture, ray_id, cd11_id, 2));
    // Unable to update a deal if it does not exist
    let missing_deal = CreditDealId::new(cd11_id.instance + 100).unwrap();
    require_throw!(update_credit_deal(&mut fixture, ray_id, missing_deal, 1));
    // Unable to update a deal if the account is not the owner
    require_throw!(update_credit_deal(&mut fixture, sam_id, cd11_id, 1));

    // Able to propose an update with a valid auto-repayment type
    let updop = make_credit_deal_update_op(sam_id, missing_deal, 2);
    try_propose(&mut fixture, Operation::CreditDealUpdate(updop), TEMP_ACCOUNT).unwrap();

    // Able to update a deal with valid data
    update_credit_deal(&mut fixture, ray_id, cd11_id, 1).unwrap();
    check_eq!(fixture.db.get::<CreditDealObject>(cd11_id.to_object_id()).unwrap().auto_repay, 1u8);
    update_credit_deal(&mut fixture, ray_id, cd11_id, 0).unwrap();
    check_eq!(fixture.db.get::<CreditDealObject>(cd11_id.to_object_id()).unwrap().auto_repay, 0u8);
    update_credit_deal(&mut fixture, ray_id, cd11_id, 2).unwrap();
    check_eq!(fixture.db.get::<CreditDealObject>(cd11_id.to_object_id()).unwrap().auto_repay, 2u8);

    // People borrow more
    let cd12_id = borrow_from_credit_offer_with(
        &mut fixture,
        por_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(310, core_id),
        1_000_000,
        0,
        Some(1),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd12_id.to_object_id()).unwrap().auto_repay, 1u8);

    let cd13_id = borrow_from_credit_offer_with(
        &mut fixture,
        np1_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(0),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd13_id.to_object_id()).unwrap().auto_repay, 0u8);

    let cd14_id = borrow_from_credit_offer_with(
        &mut fixture,
        np2_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(2),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd14_id.to_object_id()).unwrap().auto_repay, 2u8);

    let cd15_id = borrow_from_credit_offer_with(
        &mut fixture,
        np3_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(2),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd15_id.to_object_id()).unwrap().auto_repay, 2u8);

    let cd16_id = borrow_from_credit_offer_with(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(1),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd16_id.to_object_id()).unwrap().auto_repay, 1u8);

    let cd17_id = borrow_from_credit_offer_with(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(190, usd_id),
        Asset::new(170, eur_id),
        1_000_000,
        0,
        Some(2),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd17_id.to_object_id()).unwrap().auto_repay, 2u8);

    check_eq!(fixture.get_balance(ray_id, usd_id), 190 * 3);
    check_eq!(fixture.get_balance(ray_id, eur_id), init_amount - 170 * 3);
    check_eq!(fixture.get_balance(por_id, usd_id), 190);
    check_eq!(fixture.get_balance(por_id, core_id), init_amount - 310);
    check_eq!(fixture.get_balance(np1_id, usd_id), 190);
    check_eq!(fixture.get_balance(np1_id, eur_id), init_amount - 170);
    check_eq!(fixture.get_balance(np2_id, usd_id), 190);
    check_eq!(fixture.get_balance(np2_id, eur_id), init_amount - 170);
    check_eq!(fixture.get_balance(np3_id, usd_id), 190);
    check_eq!(fixture.get_balance(np3_id, eur_id), init_amount - 170);

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 10000);
        check_eq!(offer.current_balance, 8670); // 10000 - 190 * 7
    }

    let cd21_id = borrow_from_credit_offer_with(
        &mut fixture,
        np4_id,
        co2_id,
        Asset::new(init_amount * 999, jpy_id),
        Asset::new(999, core_id),
        4_000_000_000,
        0,
        Some(1),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd21_id.to_object_id()).unwrap().auto_repay, 1u8);

    let cd22_id = borrow_from_credit_offer_with(
        &mut fixture,
        np5_id,
        co2_id,
        Asset::new(init_amount, jpy_id),
        Asset::new(1, core_id),
        4_000_000_000,
        0,
        Some(2),
    )
    .unwrap();

    check_eq!(fixture.db.get::<CreditDealObject>(cd22_id.to_object_id()).unwrap().auto_repay, 2u8);

    check_eq!(fixture.get_balance(np4_id, jpy_id), init_amount * 999);
    check_eq!(fixture.get_balance(np4_id, core_id), init_amount - 999);
    check_eq!(fixture.get_balance(np5_id, jpy_id), init_amount);
    check_eq!(fixture.get_balance(np5_id, core_id), init_amount - 1);

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, init_amount * 1000);
        check_eq!(offer.current_balance, 0);
    }

    // Setup blacklists
    {
        let mut uop = AssetUpdateOperation {
            asset_to_update: eur_id,
            issuer: sam_id,
            new_options: fixture.asset(eur_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        // The EUR blacklist is managed by Sam
        uop.new_options.blacklist_authorities.insert(sam_id);
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(uop));
        fixture.push_transaction().unwrap();

        // Upgrade Sam so that he can manage the blacklist
        fixture.upgrade_to_lifetime_member(sam_id).unwrap();

        // Add np2 to the EUR blacklist
        let wop = AccountWhitelistOperation {
            authorizing_account: sam_id,
            account_to_list: np2_id,
            new_listing: AccountListing::BlackListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }
    {
        let mut uop = AssetUpdateOperation {
            asset_to_update: usd_id,
            issuer: ted_id,
            new_options: fixture.asset(usd_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        // The USD blacklist is managed by Ted
        uop.new_options.blacklist_authorities.insert(ted_id);
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(uop));
        fixture.push_transaction().unwrap();

        // Upgrade Ted so that he can manage the blacklist
        fixture.upgrade_to_lifetime_member(ted_id).unwrap();

        // Add np3 to the USD blacklist
        let wop = AccountWhitelistOperation {
            authorizing_account: ted_id,
            account_to_list: np3_id,
            new_listing: AccountListing::BlackListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Let the credit deals expire
    generate_until_with_history(
        fixture,
        app,
        TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 3600),
    );
    generate_block_with_history(fixture, app);

    require_no_object::<CreditDealObject>(&fixture, cd11_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd12_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd13_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd14_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd15_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd16_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd17_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd21_id.to_object_id());
    require_no_object::<CreditDealObject>(&fixture, cd22_id.to_object_id());

    // Ray fully repaid cd11, fee = round_up(190 * 3 / 100) = 6
    // Por is unable to repay cd12 due to insufficient balance
    // Np1 decided to not pay cd13
    // Np2 failed to repay cd14 due to blacklisting
    // Np3 is blacklisted by the collateral asset (EUR), however it doesn't affect the repayment for cd15
    //   Balance was 190
    //   cd15 debt was 190, collateral was 170
    //   To repay: round_down(190 * 100 / 103) = 184
    //   Collateral released = round_down(184 * 170 / 190) = 164
    //   Updated repay amount = round_up(164 * 190 / 170) = 184
    //   Fee = round_up(184 * 3 / 100) = 6
    //   Total Pays = 184 + 6 = 190
    //   New balance = 190 - 190 = 0
    //   cd17 unpaid debt = 190 - 184 = 6, unreleased collateral = 170 - 164 = 6
    // Ray fully repaid cd16, fee = round_up(190 * 3 / 100) = 6
    // Ray partially repaid cd17
    //   Balance was 190 - 6 * 2 = 178
    //   cd17 debt was 190, collateral was 170
    //   To repay: round_down(178 * 100 / 103) = 172
    //   Collateral released = round_down(172 * 170 / 190) = 153
    //   Updated repay amount = round_up(153 * 190 / 170) = 171
    //   Fee = round_up(171 * 3 / 100) = 6
    //   Total Pays = 171 + 6 = 177
    //   New balance = 178 - 177 = 1
    //   cd17 unpaid debt = 190 - 171 = 19, unreleased collateral = 170 - 153 = 17
    // Np4 is unable to repay cd21 due to amount overflow or insufficient balance
    // Np5 did not repay cd22 because no collateral will be returned on partial repayment

    {
        let offer = fixture.db.get::<CreditOfferObject>(co1_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 9429); // 10000 - 190 * 3 - 6 - 19 + 6 * 4
        check_eq!(offer.current_balance, 9429);
    }

    {
        let offer = fixture.db.get::<CreditOfferObject>(co2_id.to_object_id()).unwrap();
        check_eq!(offer.total_balance, 0);
        check_eq!(offer.current_balance, 0);
    }

    check_eq!(fixture.get_balance(sam_id, core_id), 310 + 999 + 1); // cd13, cd21, cd22
    check_eq!(fixture.get_balance(sam_id, usd_id), init_amount - 10000); // no change
    check_eq!(fixture.get_balance(sam_id, eur_id), 170 * 2 + 6 + 17); // cd12, cd14, cd15, cd17
    check_eq!(fixture.get_balance(sam_id, jpy_id), 0); // no change

    check_eq!(fixture.get_balance(ray_id, usd_id), 1);
    check_eq!(fixture.get_balance(ray_id, eur_id), init_amount - 17);
    check_eq!(fixture.get_balance(por_id, usd_id), 190);
    check_eq!(fixture.get_balance(por_id, core_id), init_amount - 310);
    check_eq!(fixture.get_balance(np1_id, usd_id), 190);
    check_eq!(fixture.get_balance(np1_id, eur_id), init_amount - 170);
    check_eq!(fixture.get_balance(np2_id, usd_id), 0);
    check_eq!(fixture.get_balance(np2_id, eur_id), init_amount - 6);
    check_eq!(fixture.get_balance(np3_id, usd_id), 190);
    check_eq!(fixture.get_balance(np3_id, eur_id), init_amount - 170);

    check_eq!(fixture.get_balance(np4_id, jpy_id), init_amount * 999);
    check_eq!(fixture.get_balance(np4_id, core_id), init_amount - 999);
    check_eq!(fixture.get_balance(np5_id, jpy_id), init_amount);
    check_eq!(fixture.get_balance(np5_id, core_id), init_amount - 1);

    // Check history API
    //
    // The C++ calls `graphene::app::history_api::get_relative_account_history`.
    // `app-core`'s `HistoryApi::get_relative_account_history` starts the walk
    // one entry below the C++ `upper_bound` (an exclusive range), dropping the
    // newest operation, and `app-core` is outside this migration task's
    // scope: [`relative_account_history`] queries the same index with the C++
    // bounds instead.

    // np5's last 2 operations are credit_deal_expired_op and credit_offer_accept_op
    let histories = relative_account_history(fixture, np5_id, 0, 2, 0);
    require_eq!(histories.len(), 2usize);
    check!(matches!(&histories[0].op, Operation::CreditDealExpired(_)));
    check!(histories[0].is_virtual);
    check!(matches!(&histories[1].op, Operation::CreditOfferAccept(_)));
    check!(!histories[1].is_virtual);

    // np4's last 2 operations are credit_deal_expired_op and credit_offer_accept_op
    let histories = relative_account_history(fixture, np4_id, 0, 2, 0);
    require_eq!(histories.len(), 2usize);
    check!(matches!(&histories[0].op, Operation::CreditDealExpired(_)));
    check!(histories[0].is_virtual);
    check!(matches!(&histories[1].op, Operation::CreditOfferAccept(_)));
    check!(!histories[1].is_virtual);

    // np2's last 4 operations are credit_deal_expired_op, credit_deal_repay_op, account_whitelist_op,
    //                             and credit_offer_accept_op
    let histories = relative_account_history(fixture, np2_id, 0, 4, 0);
    require_eq!(histories.len(), 4usize);
    check!(matches!(&histories[0].op, Operation::CreditDealExpired(_)));
    check!(histories[0].is_virtual);
    check!(matches!(&histories[1].op, Operation::CreditDealRepay(_)));
    check!(histories[1].is_virtual);
    check!(matches!(&histories[2].op, Operation::AccountWhitelist(_)));
    check!(!histories[2].is_virtual);
    check!(matches!(&histories[3].op, Operation::CreditOfferAccept(_)));
    check!(!histories[3].is_virtual);

    // ray's last 10 operations are 1 * credit_deal_expired_op, 3 * credit_deal_repay_op,
    //                              2 * credit_offer_accept_op,
    //                              3 * credit_deal_update_op, 1 * credit_accept_op
    let histories = relative_account_history(fixture, ray_id, 0, 10, 0);
    require_eq!(histories.len(), 10usize);
    check!(matches!(&histories[0].op, Operation::CreditDealExpired(_)));
    check!(histories[0].is_virtual);
    check!(matches!(&histories[1].op, Operation::CreditDealRepay(_)));
    check!(histories[1].is_virtual);
    check!(matches!(&histories[2].op, Operation::CreditDealRepay(_)));
    check!(histories[2].is_virtual);
    check!(matches!(&histories[3].op, Operation::CreditDealRepay(_)));
    check!(histories[3].is_virtual);
    check!(matches!(&histories[4].op, Operation::CreditOfferAccept(_)));
    check!(!histories[4].is_virtual);
    check!(matches!(&histories[5].op, Operation::CreditOfferAccept(_)));
    check!(!histories[5].is_virtual);
    check!(matches!(&histories[6].op, Operation::CreditDealUpdate(_)));
    check!(!histories[6].is_virtual);
    check!(matches!(&histories[7].op, Operation::CreditDealUpdate(_)));
    check!(!histories[7].is_virtual);
    check!(matches!(&histories[8].op, Operation::CreditDealUpdate(_)));
    check!(!histories[8].is_virtual);
    check!(matches!(&histories[9].op, Operation::CreditOfferAccept(_)));
    check!(!histories[9].is_virtual);
}

/// `credit_offer_tests/credit_offer_apis_test`: the `database_api` credit offer
/// and credit deal queries, their pagination and their limits.
#[test]
fn credit_offer_apis_test() {
    let mut app_fixture = AppFixture::for_test("credit_offer_apis_test", "credit_offer_tests");
    let fixture = &mut app_fixture.fixture;

    // Pass the hard fork time
    fixture
        .generate_blocks_until(hardfork_core_2362_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(*fixture, bob, ray, sam, ted);
    let bob_id = bob.id;
    let ray_id = ray.id;
    let sam_id = sam.id;
    let ted_id = ted.id;

    let init_amount = INIT_AMOUNT;
    for account in [bob_id, ray_id, sam_id, ted_id] {
        fixture
            .fund(account, Asset::new(init_amount, AssetId::default()))
            .unwrap();
    }

    let core_id = AssetId::default();

    let usd_id = fixture.create_user_issued_asset("MYUSD").unwrap();
    for account in [bob_id, ray_id, sam_id, ted_id] {
        fixture
            .issue_uia(account, Asset::new(init_amount, usd_id))
            .unwrap();
    }

    let eur_id = create_uia(&mut *fixture, "MYEUR", sam_id, IssuerPermissions::WHITE_LIST).unwrap();
    for account in [bob_id, ray_id, sam_id, ted_id] {
        fixture
            .issue_uia(account, Asset::new(init_amount, eur_id))
            .unwrap();
    }

    // create credit offers
    let collateral_map_core = collateral_map(&[
        (usd_id, price(1, core_id, 2, usd_id)),
        (eur_id, price(1, core_id, 1, eur_id)),
    ]);

    let collateral_map_usd = collateral_map(&[(eur_id, price(1, usd_id, 1, eur_id))]);

    let collateral_map_eur = collateral_map(&[(core_id, price(1, eur_id, 3, core_id))]);

    let disable_time = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + days(1));

    let co1_id = create_credit_offer(
        &mut *fixture,
        sam_id,
        core_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time,
        collateral_map_core,
        borrowers_map(&[]),
    )
    .unwrap();

    let co2_id = create_credit_offer(
        &mut *fixture,
        ted_id,
        usd_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time,
        collateral_map_usd.clone(),
        borrowers_map(&[]),
    )
    .unwrap();

    let co3_id = create_credit_offer(
        &mut *fixture,
        sam_id,
        eur_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time,
        collateral_map_eur.clone(),
        borrowers_map(&[]),
    )
    .unwrap();

    let co4_id = create_credit_offer(
        &mut *fixture,
        sam_id,
        eur_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time,
        collateral_map_eur.clone(),
        borrowers_map(&[]),
    )
    .unwrap();

    let co5_id = create_credit_offer(
        &mut *fixture,
        sam_id,
        usd_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time,
        collateral_map_usd.clone(),
        borrowers_map(&[]),
    )
    .unwrap();

    let co6_id = create_credit_offer(
        &mut *fixture,
        ted_id,
        usd_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time,
        collateral_map_usd,
        borrowers_map(&[]),
    )
    .unwrap();

    fixture.generate_block();

    // Check database API
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::with_options(app, app.get_options());

        // List all credit offers
        let mut offers = db_api.list_credit_offers(None, None).unwrap();
        require_eq!(offers.len(), 6usize);
        check_eq!(offers.first().unwrap().base.id, co1_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co6_id.to_object_id());

        // Pagination : the first page
        offers = db_api.list_credit_offers(Some(5), None).unwrap();
        require_eq!(offers.len(), 5usize);
        check_eq!(offers.first().unwrap().base.id, co1_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co5_id.to_object_id());

        // Pagination : the last page
        offers = db_api.list_credit_offers(Some(5), Some(co3_id)).unwrap();
        require_eq!(offers.len(), 4usize);
        check_eq!(offers.first().unwrap().base.id, co3_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co6_id.to_object_id());

        // Limit too large
        require_throw!(db_api.list_credit_offers(Some(102), None));

        // Get all credit offers owned by Sam
        offers = db_api.get_credit_offers_by_owner("sam", None, None).unwrap();
        require_eq!(offers.len(), 4usize);
        check_eq!(offers.first().unwrap().base.id, co1_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co5_id.to_object_id());

        // Pagination : the first page
        offers = db_api.get_credit_offers_by_owner("sam", Some(3), None).unwrap();
        require_eq!(offers.len(), 3usize);
        check_eq!(offers.first().unwrap().base.id, co1_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co4_id.to_object_id());

        // Pagination : another page
        offers = db_api.get_credit_offers_by_owner("sam", Some(3), Some(co2_id)).unwrap();
        require_eq!(offers.len(), 3usize);
        check_eq!(offers.first().unwrap().base.id, co3_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co5_id.to_object_id());

        // Pagination : the first page of credit offers owned by Ted
        offers = db_api
            .get_credit_offers_by_owner(&format!("1.2.{}", ted_id.instance), Some(3), None)
            .unwrap();
        require_eq!(offers.len(), 2usize);
        check_eq!(offers.first().unwrap().base.id, co2_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co6_id.to_object_id());

        // Nonexistent account
        require_throw!(db_api.get_credit_offers_by_owner("nonexistent-account", None, None));

        // Limit too large
        require_throw!(db_api.get_credit_offers_by_owner("ted", Some(102), None));

        // Get all credit offers whose asset type is USD
        offers = db_api.get_credit_offers_by_asset("MYUSD", None, None).unwrap();
        require_eq!(offers.len(), 3usize);
        check_eq!(offers.first().unwrap().base.id, co2_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co6_id.to_object_id());

        // Pagination : the first page
        offers = db_api.get_credit_offers_by_asset("MYUSD", Some(2), None).unwrap();
        require_eq!(offers.len(), 2usize);
        check_eq!(offers.first().unwrap().base.id, co2_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co5_id.to_object_id());

        // Pagination : another page
        offers = db_api.get_credit_offers_by_asset("MYUSD", Some(2), Some(co4_id)).unwrap();
        require_eq!(offers.len(), 2usize);
        check_eq!(offers.first().unwrap().base.id, co5_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co6_id.to_object_id());

        // Pagination : the first page of credit offers whose asset type is CORE
        offers = db_api.get_credit_offers_by_asset("1.3.0", Some(2), None).unwrap();
        require_eq!(offers.len(), 1usize);
        check_eq!(offers.first().unwrap().base.id, co1_id.to_object_id());
        check_eq!(offers.last().unwrap().base.id, co1_id.to_object_id());

        // Nonexistent asset
        require_throw!(db_api.get_credit_offers_by_asset("NOSUCHASSET", None, None));

        // Limit too large
        require_throw!(db_api.get_credit_offers_by_asset("MYUSD", Some(102), None));
    });

    // Create credit deals
    let fixture = &mut app_fixture.fixture;
    // Offer owner : sam
    let cd11_id = borrow_from_credit_offer(
        &mut *fixture,
        ray_id,
        co1_id,
        Asset::new(100, core_id),
        Asset::new(200, usd_id),
    )
    .unwrap();

    // Offer owner : sam
    let cd12_id = borrow_from_credit_offer(
        &mut *fixture,
        ray_id,
        co1_id,
        Asset::new(150, core_id),
        Asset::new(400, eur_id),
    )
    .unwrap();

    // Offer owner : sam
    let cd13_id = borrow_from_credit_offer(
        &mut *fixture,
        bob_id,
        co1_id,
        Asset::new(200, core_id),
        Asset::new(600, eur_id),
    )
    .unwrap();

    // Offer owner : ted
    let cd21_id = borrow_from_credit_offer(
        &mut *fixture,
        bob_id,
        co2_id,
        Asset::new(500, usd_id),
        Asset::new(500, eur_id),
    )
    .unwrap();

    // Offer owner : sam
    let cd31_id = borrow_from_credit_offer(
        &mut *fixture,
        bob_id,
        co3_id,
        Asset::new(500, eur_id),
        Asset::new(5000, core_id),
    )
    .unwrap();

    // Offer owner : sam
    let cd51_id = borrow_from_credit_offer(
        &mut *fixture,
        ray_id,
        co5_id,
        Asset::new(400, usd_id),
        Asset::new(800, eur_id),
    )
    .unwrap();

    fixture.generate_block();

    // Since all APIs are now calling the same template function,
    // no need to to test with many cases only for pagination.
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::with_options(app, app.get_options());

        let deals = db_api.list_credit_deals(None, None).unwrap();
        require_eq!(deals.len(), 6usize);
        check_eq!(deals.first().unwrap().base.id, cd11_id.to_object_id());
        check_eq!(deals.last().unwrap().base.id, cd51_id.to_object_id());

        let deals = db_api.get_credit_deals_by_offer_id(co1_id, None, None).unwrap();
        require_eq!(deals.len(), 3usize);
        check_eq!(deals[0].base.id, cd11_id.to_object_id());
        check_eq!(deals[1].base.id, cd12_id.to_object_id());
        check_eq!(deals[2].base.id, cd13_id.to_object_id());

        let deals = db_api.get_credit_deals_by_offer_owner("sam", None, None).unwrap();
        require_eq!(deals.len(), 5usize);
        check_eq!(deals[0].base.id, cd11_id.to_object_id());
        check_eq!(deals[1].base.id, cd12_id.to_object_id());
        check_eq!(deals[2].base.id, cd13_id.to_object_id());
        check_eq!(deals[3].base.id, cd31_id.to_object_id());
        check_eq!(deals[4].base.id, cd51_id.to_object_id());

        let deals = db_api.get_credit_deals_by_borrower("bob", None, None).unwrap();
        require_eq!(deals.len(), 3usize);
        check_eq!(deals[0].base.id, cd13_id.to_object_id());
        check_eq!(deals[1].base.id, cd21_id.to_object_id());
        check_eq!(deals[2].base.id, cd31_id.to_object_id());

        let deals = db_api.get_credit_deals_by_debt_asset("MYUSD", None, None).unwrap();
        require_eq!(deals.len(), 2usize);
        check_eq!(deals[0].base.id, cd21_id.to_object_id());
        check_eq!(deals[1].base.id, cd51_id.to_object_id());

        let deals = db_api
            .get_credit_deals_by_collateral_asset("MYEUR", None, None)
            .unwrap();
        require_eq!(deals.len(), 4usize);
        check_eq!(deals[0].base.id, cd12_id.to_object_id());
        check_eq!(deals[1].base.id, cd13_id.to_object_id());
        check_eq!(deals[2].base.id, cd21_id.to_object_id());
        check_eq!(deals[3].base.id, cd51_id.to_object_id());
    });
}

/// `credit_offer_tests/credit_deal_auto_repay_hardfork_time_test`: before the
/// core-2595 hard fork, the auto-repay extension and credit deal updates are
/// unavailable.
#[test]
fn credit_deal_auto_repay_hardfork_time_test() {
    let mut fixture =
        fixture_for("credit_deal_auto_repay_hardfork_time_test", "credit_offer_tests");

    // Proceeds to a recent hard fork
    fixture
        .generate_blocks_until(hardfork_core_2362_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    actors!(fixture, ray, sam, ted);
    let ray_id = ray.id;
    let sam_id = sam.id;

    let init_amount = INIT_AMOUNT;
    fixture
        .fund(ray_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();
    fixture
        .fund(sam_id, Asset::new(init_amount, AssetId::default()))
        .unwrap();

    let core_id = AssetId::default();

    let usd_id = create_uia(
        &mut fixture,
        "MYUSD",
        ted.id,
        protocol::types::permissions::IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    fixture
        .issue_uia(ray_id, Asset::new(init_amount, usd_id))
        .unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, usd_id))
        .unwrap();

    let eur_id = create_uia(
        &mut fixture,
        "MYEUR",
        sam_id,
        protocol::types::permissions::IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    fixture
        .issue_uia(ray_id, Asset::new(init_amount, eur_id))
        .unwrap();
    fixture
        .issue_uia(sam_id, Asset::new(init_amount, eur_id))
        .unwrap();

    // create a credit offer
    let disable_time1 = TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + minutes(20), // 20 minutes after init
    );

    let collateral_map1 = collateral_map(&[
        (usd_id, price(1, core_id, 2, usd_id)),
        (eur_id, price(1, core_id, 1, eur_id)),
    ]);

    let co1_id = create_credit_offer(
        &mut fixture,
        sam_id,
        core_id,
        10000,
        30000,
        3600,
        0,
        true,
        disable_time1,
        collateral_map1,
        borrowers_map(&[]),
    )
    .unwrap();

    // Before the hard fork, unable to borrow with the "auto-repay" extension
    // field enabled or propose to do so
    for auto_repay in [0u8, 1, 2] {
        require_throw!(borrow_from_credit_offer_with(
            &mut fixture,
            ray_id,
            co1_id,
            Asset::new(100, core_id),
            Asset::new(200, usd_id),
            1_000_000,
            0,
            Some(auto_repay),
        ));
    }

    for auto_repay in [0u8, 1, 2] {
        let accop = make_credit_offer_accept_op(
            ray_id,
            co1_id,
            Asset::new(100, core_id),
            Asset::new(200, usd_id),
            1_000_000,
            0,
            Some(auto_repay),
        );
        require_throw!(try_propose(
            &mut fixture,
            Operation::CreditOfferAccept(accop),
            TEMP_ACCOUNT
        ));
    }

    // borrow
    let cd11_id = borrow_from_credit_offer(
        &mut fixture,
        ray_id,
        co1_id,
        Asset::new(100, core_id),
        Asset::new(200, usd_id),
    )
    .unwrap();

    check_eq!(fixture.db.get::<chain_core::defi::CreditDealObject>(cd11_id.to_object_id()).unwrap().auto_repay, 0u8);

    // Before the hard fork, unable to update a credit deal
    // or update with proposals
    require_throw!(update_credit_deal(&mut fixture, ray_id, cd11_id, 1));

    let updop = make_credit_deal_update_op(ray_id, cd11_id, 1);
    require_throw!(try_propose(
        &mut fixture,
        Operation::CreditDealUpdate(updop),
        TEMP_ACCOUNT
    ));
}
