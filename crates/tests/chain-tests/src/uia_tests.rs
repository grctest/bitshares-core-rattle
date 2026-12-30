//! Port of `tests/tests/uia_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( uia_tests, database_fixture )`.
//! User-issued assets, their flags and their issue/transfer authorization are
//! all chain-level, so the port uses [`DatabaseFixture`] directly.
//!
//! `graphene::chain::is_authorized_asset` is
//! [`chain_core::db_market::is_authorized_asset`]. `transfer_whitelist_uia`
//! invokes `issue_whitelist_uia` with `INVOKE`, which runs the body on the
//! same fixture; the port factors that body into [`pass_issue_whitelist_uia`]
//! and both tests call it, as `bsip86_tests` does for its `INVOKE`.
//!
//! Deliberate difference: the C++ asset-name test builds `std::string`s from
//! raw bytes 0..=255. A Rust `String` is UTF-8, so bytes 128..=255 cannot be
//! represented at all; they are checked as "not allowed", which is what the
//! C++ expects of them too (only `[A-Z0-9.]` is valid).

use parity_vectors::database_fixture::{AdditionalAssetOptions, DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check, check_eq, graphene_require_throw, require_eq};
use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::{AssetCreateOperation, AssetUpdateOperation, IdSet};
use protocol::auth::account::{AccountListing, AccountWhitelistOperation};
use protocol::core::operations::{AssetIssueOperation, Operation, OpWrapper};
use protocol::core::proposal::ProposalCreateOperation;
use protocol::ops::transfer::OverrideTransferOperation;
use protocol::types::config::MAX_MARKET_FEE_PERCENT;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::permissions::IssuerPermissions;

use chain_core::asset::{AssetDynamicDataObject, AssetIndex};
use db_core::index::Index;
use chain_core::db_market::is_authorized_asset;
use chain_core::hardfork::{
    hardfork_385_time, hardfork_core_2295_time,
};

use fc_base::safe::Safe;

use crate::test_setup::fixture_for;

/// `price(asset(1, asset_id_type(1)), asset(1))`: the fixture's default core
/// exchange rate for a user-issued asset.
fn default_cer() -> Price {
    Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    )
}

/// `create_user_issued_asset(name, issuer, flags)` with the C++ defaults:
/// the default core exchange rate, precision 2, no market fee and no extra
/// options.
fn create_uia(
    fixture: &mut DatabaseFixture,
    name: &str,
    issuer: AccountId,
    flags: u16,
) -> Result<AssetId, chain_core::database::ChainError> {
    fixture.create_user_issued_asset_with(
        name,
        issuer,
        flags,
        default_cer(),
        2,
        0,
        AdditionalAssetOptions::default(),
    )
}

/// `uia_tests/create_advanced_uia`: a create operation that sets every option
/// field produces the matching asset object and dynamic data.
#[test]
fn create_advanced_uia() {
    let mut fixture = fixture_for("create_advanced_uia", "uia_tests");
    let test_asset_id = AssetId::from_object_id(
        fixture
            .db
            .get_index_type::<AssetIndex>()
            .unwrap()
            .get_next_id(),
    )
    .unwrap();
    let mut creator = AssetCreateOperation::default();
    creator.issuer = AccountId::default();
    creator.fee = Asset::default();
    creator.symbol = "ADVANCED".to_string();
    creator.common_options.max_supply = Safe::new(100_000_000);
    creator.precision = 2;
    creator.common_options.market_fee_percent = (MAX_MARKET_FEE_PERCENT / 100) as u16; // 1%
    creator.common_options.issuer_permissions = IssuerPermissions::CHARGE_MARKET_FEE
        | IssuerPermissions::WHITE_LIST
        | IssuerPermissions::OVERRIDE_AUTHORITY
        | IssuerPermissions::TRANSFER_RESTRICTED
        | IssuerPermissions::DISABLE_CONFIDENTIAL;
    creator.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE
        | IssuerPermissions::WHITE_LIST
        | IssuerPermissions::OVERRIDE_AUTHORITY
        | IssuerPermissions::DISABLE_CONFIDENTIAL;
    creator.common_options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    let mut authorities: IdSet<protocol::types::ids::AccountKind> = IdSet::new();
    authorities.insert(AccountId::default());
    creator.common_options.whitelist_authorities = authorities.clone();
    creator.common_options.blacklist_authorities = authorities;

    fixture.trx.operations.push(Operation::AssetCreate(creator));
    fixture.push_transaction().unwrap();

    let test_asset = fixture.asset(test_asset_id).unwrap();
    check!(test_asset.symbol == "ADVANCED");
    check_eq!(
        &Asset::new(1, test_asset_id) * &test_asset.options.core_exchange_rate,
        Asset::new(2, AssetId::default())
    );
    check!(test_asset.options.flags & IssuerPermissions::WHITE_LIST != 0);
    check_eq!(test_asset.options.max_supply, Safe::new(100_000_000));
    check!(test_asset.bitasset_data_id.is_none());
    check_eq!(
        test_asset.options.market_fee_percent,
        (MAX_MARKET_FEE_PERCENT / 100) as u16
    );

    let test_asset_dynamic_data: &AssetDynamicDataObject =
        test_asset.dynamic_data(&fixture.db).unwrap();
    check_eq!(test_asset_dynamic_data.current_supply, 0);
    check_eq!(test_asset_dynamic_data.accumulated_fees, 0);
    check_eq!(test_asset_dynamic_data.fee_pool, 0);
}

/// `uia_tests/override_transfer_test`: an issuer may override-transfer only
/// with the `override_authority` flag, and only with its own signature.
#[test]
fn override_transfer_test() {
    let mut fixture = fixture_for("override_transfer_test", "uia_tests");
    actors!(fixture, dan, eric, sam);
    let advanced = create_uia(
        &mut fixture,
        "ADVANCED",
        sam.id,
        IssuerPermissions::OVERRIDE_AUTHORITY,
    )
    .unwrap();
    fixture
        .issue_uia(dan.id, Asset::new(1000, advanced))
        .unwrap();
    require_eq!(fixture.get_balance(dan.id, advanced), 1000);

    let otrans = OverrideTransferOperation {
        issuer: fixture.asset(advanced).unwrap().issuer,
        from: dan.id,
        to: eric.id,
        amount: Asset::new(100, advanced),
        ..OverrideTransferOperation::default()
    };
    fixture.trx.operations = vec![Operation::OverrideTransfer(otrans)];

    // Throws without a signature.
    graphene_require_throw!(fixture.push_transaction_with(0));
    // Throws with dan's signature.
    fixture.sign(&dan.private_key);
    graphene_require_throw!(fixture.push_transaction_with(0));
    // Passes with the issuer's signature.
    fixture.trx_signatures.clear();
    fixture.sign(&sam.private_key);
    fixture.push_transaction_with(0).unwrap();

    require_eq!(fixture.get_balance(dan.id, advanced), 900);
    require_eq!(fixture.get_balance(eric.id, advanced), 100);
}

/// `uia_tests/override_transfer_test2`: without the `override_authority`
/// flag the issuer's signature is not enough.
#[test]
fn override_transfer_test2() {
    let mut fixture = fixture_for("override_transfer_test2", "uia_tests");
    actors!(fixture, dan, eric, sam);
    let advanced = create_uia(&mut fixture, "ADVANCED", sam.id, 0).unwrap();
    fixture
        .issue_uia(dan.id, Asset::new(1000, advanced))
        .unwrap();
    require_eq!(fixture.get_balance(dan.id, advanced), 1000);

    fixture.trx.operations.clear();
    let otrans = OverrideTransferOperation {
        issuer: fixture.asset(advanced).unwrap().issuer,
        from: dan.id,
        to: eric.id,
        amount: Asset::new(100, advanced),
        ..OverrideTransferOperation::default()
    };
    fixture.trx.operations.push(Operation::OverrideTransfer(otrans));

    // Throws without a signature.
    graphene_require_throw!(fixture.push_transaction_with(0));
    // Throws with dan's signature.
    fixture.sign(&dan.private_key);
    graphene_require_throw!(fixture.push_transaction_with(0));
    // Fails because the override_authority flag is not set.
    fixture.trx_signatures.clear();
    fixture.sign(&sam.private_key);
    graphene_require_throw!(fixture.push_transaction_with(0));

    require_eq!(fixture.get_balance(dan.id, advanced), 1000);
    require_eq!(fixture.get_balance(eric.id, advanced), 0);
}

/// `uia_tests/override_transfer_whitelist_test`: after a whitelist authority
/// is set, an override transfer needs its parties whitelisted, and core-2295
/// changes the outcome.
#[test]
fn override_transfer_whitelist_test() {
    let mut fixture = fixture_for("override_transfer_whitelist_test", "uia_tests");
    actors!(fixture, dan, eric, sam);
    let advanced = create_uia(
        &mut fixture,
        "ADVANCED",
        sam.id,
        IssuerPermissions::WHITE_LIST | IssuerPermissions::OVERRIDE_AUTHORITY,
    )
    .unwrap();
    let advanced_id = advanced;
    fixture
        .issue_uia(dan.id, Asset::new(1000, advanced))
        .unwrap();
    require_eq!(fixture.get_balance(dan.id, advanced), 1000);

    let mut otrans = OverrideTransferOperation {
        issuer: fixture.asset(advanced).unwrap().issuer,
        from: dan.id,
        to: eric.id,
        amount: Asset::new(100, advanced),
        ..OverrideTransferOperation::default()
    };
    fixture.trx.operations.clear();
    fixture
        .trx
        .operations
        .push(Operation::OverrideTransfer(otrans.clone()));
    fixture.push_transaction().unwrap();

    require_eq!(fixture.get_balance(dan.id, advanced), 900);
    require_eq!(fixture.get_balance(eric.id, advanced), 100);

    // Make a whitelist, now it should fail
    {
        let mut uop = AssetUpdateOperation {
            issuer: fixture.asset(advanced_id).unwrap().issuer,
            asset_to_update: advanced_id,
            new_options: fixture.asset(advanced_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        // The whitelist is managed by dan
        uop.new_options.whitelist_authorities.insert(dan.id);
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AssetUpdate(uop));
        fixture.push_transaction().unwrap();
        let whitelist_auths = &fixture.asset(advanced_id).unwrap().options.whitelist_authorities;
        check!(whitelist_auths.contains(&dan.id));

        // Upgrade dan so that he can manage the whitelist
        fixture.upgrade_to_lifetime_member(dan.id).unwrap();

        // Add eric to the whitelist, but do not add dan
        let wop = AccountWhitelistOperation {
            authorizing_account: dan.id,
            account_to_list: eric.id,
            new_listing: AccountListing::WhiteListed.value(),
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations.clear();
        fixture.trx.operations.push(Operation::AccountWhitelist(wop));
        fixture.push_transaction().unwrap();
    }

    // Fail because there is a whitelist authority and dan is not whitelisted
    fixture.trx.operations.clear();
    fixture
        .trx
        .operations
        .push(Operation::OverrideTransfer(otrans.clone()));
    graphene_require_throw!(fixture.push_transaction());

    // Balances did not change
    require_eq!(fixture.get_balance(dan.id, advanced), 900);
    require_eq!(fixture.get_balance(eric.id, advanced), 100);

    // Apply core-2295 hardfork
    fixture
        .generate_blocks_until(hardfork_core_2295_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    // Now it's able to override-transfer from dan to eric
    fixture.push_transaction().unwrap();

    // Check new balances
    require_eq!(fixture.get_balance(dan.id, advanced_id), 800);
    require_eq!(fixture.get_balance(eric.id, advanced_id), 200);

    // Still can not override-transfer to sam because he is not whitelisted
    otrans.to = sam.id;
    fixture.trx.operations.clear();
    fixture.trx.operations.push(Operation::OverrideTransfer(otrans));
    graphene_require_throw!(fixture.push_transaction());

    fixture.generate_block();
}

/// The body of `uia_tests/issue_whitelist_uia`, shared with
/// [`transfer_whitelist_uia`] as `INVOKE` shares it.
fn pass_issue_whitelist_uia(fixture: &mut DatabaseFixture) {
    let izzy_id = fixture
        .create_account("izzy", parity_vectors::keys::generate_public_key("izzy"))
        .unwrap();
    let uia_id = create_uia(fixture, "ADVANCED", izzy_id, IssuerPermissions::WHITE_LIST).unwrap();
    let nathan_id = fixture
        .create_account(
            "nathan",
            parity_vectors::keys::generate_public_key("nathan"),
        )
        .unwrap();
    let vikram_id = fixture
        .create_account(
            "vikram",
            parity_vectors::keys::generate_public_key("vikram"),
        )
        .unwrap();
    fixture.trx_clear();

    let op = AssetIssueOperation {
        issuer: fixture.asset(uia_id).unwrap().issuer,
        asset_to_issue: Asset::new(1000, uia_id),
        issue_to_account: nathan_id,
        ..AssetIssueOperation::default()
    };
    fixture.trx.operations.push(Operation::AssetIssue(op.clone()));
    fixture.set_expiration();
    fixture.push_transaction().unwrap();

    check!(is_authorized_asset(
        &fixture.db,
        fixture.account(nathan_id).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));
    check_eq!(fixture.get_balance(nathan_id, uia_id), 1000);

    // committee-account is free as well
    check!(is_authorized_asset(
        &fixture.db,
        fixture.account(AccountId::default()).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));

    // Make a whitelist, now it should fail
    {
        let uop = AssetUpdateOperation {
            issuer: izzy_id,
            asset_to_update: uia_id,
            new_options: {
                let mut options = fixture.asset(uia_id).unwrap().options.clone();
                options.whitelist_authorities.insert(izzy_id);
                options
            },
            ..AssetUpdateOperation::default()
        };
        *fixture.trx.operations.last_mut().unwrap() = Operation::AssetUpdate(uop);
        fixture.push_transaction().unwrap();
        check!(fixture
            .asset(uia_id)
            .unwrap()
            .options
            .whitelist_authorities
            .contains(&izzy_id));
    }

    // Fail because there is a whitelist authority and I'm not whitelisted
    *fixture.trx.operations.last_mut().unwrap() = Operation::AssetIssue(op.clone());
    graphene_require_throw!(fixture.push_transaction());

    // committee-account is blocked as well
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(AccountId::default()).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));

    let mut wop = AccountWhitelistOperation {
        authorizing_account: izzy_id,
        account_to_list: vikram_id,
        new_listing: AccountListing::WhiteListed.value(),
        ..AccountWhitelistOperation::default()
    };

    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop.clone());
    // Fail because the whitelist function is restricted to members only
    graphene_require_throw!(fixture.push_transaction());
    fixture.upgrade_to_lifetime_member(izzy_id).unwrap();
    fixture.trx.operations.clear();
    fixture
        .trx
        .operations
        .push(Operation::AccountWhitelist(wop.clone()));
    fixture.push_transaction().unwrap();

    // Still fail after an irrelevant account was added
    *fixture.trx.operations.last_mut().unwrap() = Operation::AssetIssue(op.clone());
    graphene_require_throw!(fixture.push_transaction());

    wop.account_to_list = nathan_id;
    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop);
    fixture.push_transaction().unwrap();
    *fixture.trx.operations.last_mut().unwrap() = Operation::AssetIssue(op);
    check_eq!(fixture.get_balance(nathan_id, uia_id), 1000);
    // Finally succeed when we were whitelisted
    fixture.push_transaction().unwrap();
    check_eq!(fixture.get_balance(nathan_id, uia_id), 2000);

    // committee-account is still blocked
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(AccountId::default()).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));
    // izzy is still blocked
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(izzy_id).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));
}

/// `uia_tests/issue_whitelist_uia`.
#[test]
fn issue_whitelist_uia() {
    let mut fixture = fixture_for("issue_whitelist_uia", "uia_tests");
    pass_issue_whitelist_uia(&mut fixture);
}

/// `uia_tests/transfer_whitelist_uia`.
#[test]
fn transfer_whitelist_uia() {
    let mut fixture = fixture_for("transfer_whitelist_uia", "uia_tests");
    pass_issue_whitelist_uia(&mut fixture);
    let advanced = fixture.get_asset("ADVANCED").unwrap();
    let uia_id = advanced;
    let nathan = fixture.get_account("nathan").unwrap();
    let dan = fixture
        .create_account("dan", parity_vectors::keys::generate_public_key("dan"))
        .unwrap();
    let izzy_id = fixture.get_account("izzy").unwrap();
    fixture.upgrade_to_lifetime_member(dan).unwrap();
    fixture.trx_clear();

    // Attempting to transfer ADVANCED from nathan to dan when dan is not
    // whitelisted should fail.
    let mut op = protocol::ops::transfer::TransferOperation {
        fee: fixture.asset(advanced).unwrap().amount(0),
        from: nathan,
        to: dan,
        amount: fixture.asset(advanced).unwrap().amount(100),
        ..protocol::ops::transfer::TransferOperation::default()
    };
    fixture.trx.operations.push(Operation::Transfer(op.clone()));
    // Fails because dan is not whitelisted.
    graphene_require_throw!(
        fixture.push_transaction(),
        ref error if error.to_string().contains("'to' account") && error.to_string().contains("not whitelisted")
    );

    // Adding dan to whitelist for asset ADVANCED
    let mut wop = AccountWhitelistOperation {
        authorizing_account: izzy_id,
        account_to_list: dan,
        new_listing: AccountListing::WhiteListed.value(),
        ..AccountWhitelistOperation::default()
    };
    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop.clone());
    fixture.push_transaction().unwrap();

    // Attempting to transfer from nathan to dan after whitelisting dan
    // should succeed.
    *fixture.trx.operations.last_mut().unwrap() = Operation::Transfer(op.clone());
    fixture.push_transaction().unwrap();

    check_eq!(fixture.get_balance(nathan, advanced), 1900);
    check_eq!(fixture.get_balance(dan, advanced), 100);

    // Attempting to blacklist nathan
    {
        // Changing the blacklist authority
        let uop = AssetUpdateOperation {
            issuer: izzy_id,
            asset_to_update: advanced,
            new_options: {
                let mut options = fixture.asset(advanced).unwrap().options.clone();
                options.blacklist_authorities.insert(izzy_id);
                options
            },
            ..AssetUpdateOperation::default()
        };
        *fixture.trx.operations.last_mut().unwrap() = Operation::AssetUpdate(uop);
        fixture.push_transaction().unwrap();
        check!(fixture
            .asset(advanced)
            .unwrap()
            .options
            .blacklist_authorities
            .contains(&izzy_id));
    }

    wop.new_listing |= AccountListing::BlackListed.value();
    wop.account_to_list = nathan;
    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop.clone());
    fixture.push_transaction().unwrap();
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(nathan).unwrap(),
        fixture.asset(advanced).unwrap()
    ));

    // Attempting to transfer from nathan after blacklisting, should fail
    op.amount = fixture.asset(advanced).unwrap().amount(50);
    *fixture.trx.operations.last_mut().unwrap() = Operation::Transfer(op.clone());
    // It fails because the fees are not in a whitelisted asset
    graphene_require_throw!(fixture.push_transaction());

    // Attempting to burn from nathan after blacklisting, should fail
    let burn = protocol::asset::asset_ops::AssetReserveOperation {
        payer: nathan,
        amount_to_reserve: fixture.asset(advanced).unwrap().amount(10),
        ..protocol::asset::asset_ops::AssetReserveOperation::default()
    };
    *fixture.trx.operations.last_mut().unwrap() = Operation::AssetReserve(burn.clone());
    // Fails because nathan is blacklisted
    graphene_require_throw!(fixture.push_transaction());

    // Attempting transfer from dan back to nathan, should fail because
    // nathan is blacklisted
    std::mem::swap(&mut op.from, &mut op.to);
    *fixture.trx.operations.last_mut().unwrap() = Operation::Transfer(op.clone());
    // Fails because nathan is blacklisted
    graphene_require_throw!(fixture.push_transaction());

    {
        // Changing the blacklist authority to dan
        let uop = AssetUpdateOperation {
            issuer: izzy_id,
            asset_to_update: advanced,
            new_options: {
                let mut options = fixture.asset(advanced).unwrap().options.clone();
                options.blacklist_authorities.clear();
                options.blacklist_authorities.insert(dan);
                options
            },
            ..AssetUpdateOperation::default()
        };
        *fixture.trx.operations.last_mut().unwrap() = Operation::AssetUpdate(uop);
        fixture.push_transaction().unwrap();
        check!(fixture
            .asset(advanced)
            .unwrap()
            .options
            .blacklist_authorities
            .contains(&dan));
    }

    // Attempting to transfer from dan back to nathan
    *fixture.trx.operations.last_mut().unwrap() = Operation::Transfer(op.clone());
    fixture.push_transaction().unwrap();
    check_eq!(fixture.get_balance(nathan, advanced), 1950);
    check_eq!(fixture.get_balance(dan, advanced), 50);

    // Blacklisting nathan by dan
    wop.authorizing_account = dan;
    wop.account_to_list = nathan;
    wop.new_listing = AccountListing::BlackListed.value();
    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop.clone());
    fixture.push_transaction().unwrap();

    *fixture.trx.operations.last_mut().unwrap() = Operation::Transfer(op.clone());
    // Fails because nathan is blacklisted
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(nathan).unwrap(),
        fixture.asset(advanced).unwrap()
    ));
    graphene_require_throw!(fixture.push_transaction());

    // Remove nathan from committee's whitelist, add him to dan's. This
    // should not authorize him to hold ADVANCED.
    wop.authorizing_account = izzy_id;
    wop.account_to_list = nathan;
    wop.new_listing = AccountListing::NoListing.value();
    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop.clone());
    fixture.push_transaction().unwrap();
    wop.authorizing_account = dan;
    wop.account_to_list = nathan;
    wop.new_listing = AccountListing::WhiteListed.value();
    *fixture.trx.operations.last_mut().unwrap() = Operation::AccountWhitelist(wop);
    fixture.push_transaction().unwrap();

    *fixture.trx.operations.last_mut().unwrap() = Operation::Transfer(op.clone());
    // Fails because nathan is not whitelisted
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(nathan).unwrap(),
        fixture.asset(advanced).unwrap()
    ));
    graphene_require_throw!(fixture.push_transaction());

    let burn = protocol::asset::asset_ops::AssetReserveOperation {
        payer: dan,
        amount_to_reserve: fixture.asset(advanced).unwrap().amount(10),
        ..protocol::asset::asset_ops::AssetReserveOperation::default()
    };
    *fixture.trx.operations.last_mut().unwrap() = Operation::AssetReserve(burn);
    fixture.push_transaction().unwrap();
    check_eq!(fixture.get_balance(dan, advanced), 40);

    // committee-account is still blocked
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(AccountId::default()).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));
    // izzy is still blocked
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(izzy_id).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));

    // Pass BSIP 86 hardfork
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_86_time(), true, SKIP_ALL)
        .unwrap();

    // committee-account is now unblocked
    check!(is_authorized_asset(
        &fixture.db,
        fixture.account(AccountId::default()).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));
    // izzy is still blocked
    check!(!is_authorized_asset(
        &fixture.db,
        fixture.account(izzy_id).unwrap(),
        fixture.asset(uia_id).unwrap()
    ));
}

/// `uia_tests/transfer_restricted_test`: the issuer can halt transfers.
#[test]
fn transfer_restricted_test() {
    let mut fixture = fixture_for("transfer_restricted_test", "uia_tests");
    actors!(fixture, sam, alice, bob);
    let sam_id = sam.id;
    let alice_id = alice.id;
    let bob_id = bob.id;
    let alice_private_key = alice.private_key.clone();

    // Issuing 1000 UIA to Alice
    let uia = create_uia(
        &mut fixture,
        "TXRX",
        sam_id,
        IssuerPermissions::TRANSFER_RESTRICTED,
    )
    .unwrap();

    // _issue_uia: an issue operation pushed with the tapos and signature
    // checks skipped.
    let issue_uia = |fixture: &mut DatabaseFixture, recipient: AccountId, amount: Asset| {
        let op = AssetIssueOperation {
            issuer: fixture.asset(amount.asset_id).unwrap().issuer,
            asset_to_issue: amount,
            issue_to_account: recipient,
            ..AssetIssueOperation::default()
        };
        let mut tx = protocol::core::transaction::Transaction::default();
        tx.operations.push(Operation::AssetIssue(op));
        fixture.trx = tx;
        fixture.set_expiration();
        fixture
            .push_transaction_with(
                chain_core::database::Database::SKIP_TAPOS_CHECK
                    | chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES,
            )
            .unwrap();
    };
    let alice_amount = fixture.asset(uia).unwrap().amount(1000);
    issue_uia(&mut fixture, alice_id, alice_amount);

    // _restrict_xfer
    let restrict_xfer = |fixture: &mut DatabaseFixture, xfer_flag: bool| {
        let mut op = AssetUpdateOperation {
            issuer: sam_id,
            asset_to_update: uia,
            new_options: fixture.asset(uia).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        if xfer_flag {
            op.new_options.flags |= IssuerPermissions::TRANSFER_RESTRICTED;
        } else {
            op.new_options.flags &= !IssuerPermissions::TRANSFER_RESTRICTED;
        }
        let mut tx = protocol::core::transaction::Transaction::default();
        tx.operations.push(Operation::AssetUpdate(op));
        fixture.trx = tx;
        fixture.set_expiration();
        fixture
            .push_transaction_with(
                chain_core::database::Database::SKIP_TAPOS_CHECK
                    | chain_core::database::Database::SKIP_TRANSACTION_SIGNATURES,
            )
            .unwrap();
    };

    // Enable transfer_restricted, send fails
    let mut xfer_op = protocol::ops::transfer::TransferOperation {
        from: alice_id,
        to: bob_id,
        amount: fixture.asset(uia).unwrap().amount(100),
        ..protocol::ops::transfer::TransferOperation::default()
    };

    // A signed transaction built by hand, so it can be pushed twice.
    let build_xfer_tx = |fixture: &mut DatabaseFixture, xfer_op: &protocol::ops::transfer::TransferOperation| {
        let mut tx = protocol::core::transaction::Transaction::default();
        tx.operations.push(Operation::Transfer(xfer_op.clone()));
        fixture.trx = tx;
        fixture.set_expiration();
        fixture.trx_signatures.clear();
        fixture.sign(&alice_private_key);
        fixture.trx.clone()
    };
    let xfer_tx = build_xfer_tx(&mut fixture, &xfer_op);

    restrict_xfer(&mut fixture, true);
    fixture.trx = xfer_tx.clone();
    graphene_require_throw!(
        fixture.push_transaction(),
        ref error if error.to_string().contains("transfer_restricted")
    );

    // Disable transfer_restricted, send succeeds
    restrict_xfer(&mut fixture, false);
    fixture.trx = xfer_tx.clone();
    fixture.push_transaction().unwrap();

    // The C++ then changes the amount to 101 without using it; the port keeps
    // the operation value around for symmetry.
    xfer_op.amount = fixture.asset(uia).unwrap().amount(101);
    check_eq!(xfer_op.amount.amount.get(), 101);
}

/// Test to see if an asset name is valid.
fn test_asset_name(
    fixture: &mut DatabaseFixture,
    acct: AccountId,
    asset_name: &str,
    allowed: bool,
) -> bool {
    if allowed {
        create_uia(fixture, asset_name, acct, IssuerPermissions::CHARGE_MARKET_FEE).is_ok()
    } else {
        create_uia(fixture, asset_name, acct, IssuerPermissions::CHARGE_MARKET_FEE).is_err()
    }
}

/// Test to see if an ascii character can be used in an asset name.
///
/// `c` is the byte of the C++ test. Bytes 128..=255 are not valid UTF-8, so
/// they cannot be part of a Rust symbol; the C++ rejects them too, so they
/// only check the "not allowed" expectation.
fn test_asset_char(
    fixture: &mut DatabaseFixture,
    acct: AccountId,
    c: u8,
    allowed_beginning: bool,
    allowed_middle: bool,
    allowed_end: bool,
) -> bool {
    let bytes = [c];
    let Ok(character) = std::str::from_utf8(&bytes) else {
        return !allowed_beginning && !allowed_middle && !allowed_end;
    };

    // beginning
    if !test_asset_name(fixture, acct, &format!("{character}CHARLIE"), allowed_beginning) {
        return false;
    }
    // middle
    if !test_asset_name(fixture, acct, &format!("CHAR{character}LIE"), allowed_middle) {
        return false;
    }
    // end
    test_asset_name(fixture, acct, &format!("CHARLIE{character}"), allowed_end)
}

/// `uia_tests/asset_name_test`: symbol validation, the ALPHA.ONE namespace
/// rule across hard forks, and every ASCII character.
#[test]
fn asset_name_test() {
    let mut fixture = fixture_for("asset_name_test", "uia_tests");
    actors!(fixture, alice, bob, sam);
    let alice_id = alice.id;
    let bob_id = bob.id;
    let sam_id = sam.id;
    let alice_private_key = alice.private_key.clone();
    let _ = sam_id;

    let has_asset = |fixture: &DatabaseFixture, symbol: &str| -> bool {
        fixture.get_asset(symbol).is_ok()
    };

    // Alice creates asset "ALPHA"
    check!(!has_asset(&fixture, "ALPHA") && !has_asset(&fixture, "ALPHA.ONE"));
    create_uia(&mut fixture, "ALPHA", alice_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    check!(has_asset(&fixture, "ALPHA") && !has_asset(&fixture, "ALPHA.ONE"));

    // Nobody can create another asset named ALPHA
    graphene_require_throw!(create_uia(
        &mut fixture,
        "ALPHA",
        bob_id,
        IssuerPermissions::CHARGE_MARKET_FEE
    ));
    check!(has_asset(&fixture, "ALPHA") && !has_asset(&fixture, "ALPHA.ONE"));
    graphene_require_throw!(create_uia(
        &mut fixture,
        "ALPHA",
        alice_id,
        IssuerPermissions::CHARGE_MARKET_FEE
    ));
    check!(has_asset(&fixture, "ALPHA") && !has_asset(&fixture, "ALPHA.ONE"));

    fixture
        .generate_blocks_until(hardfork_385_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    // Bob can't create ALPHA.ONE
    graphene_require_throw!(create_uia(
        &mut fixture,
        "ALPHA.ONE",
        bob_id,
        IssuerPermissions::CHARGE_MARKET_FEE
    ));
    check!(has_asset(&fixture, "ALPHA") && !has_asset(&fixture, "ALPHA.ONE"));

    // Alice can create ALPHA.ONE
    create_uia(
        &mut fixture,
        "ALPHA.ONE",
        alice_id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    check!(has_asset(&fixture, "ALPHA") && has_asset(&fixture, "ALPHA.ONE"));

    // create a proposal to create asset ending in a number
    let core = AssetId::default();
    let mut op_p = AssetCreateOperation {
        issuer: alice_id,
        symbol: "SP500".to_string(),
        common_options: {
            let mut options = protocol::asset::asset_ops::AssetOptions::default();
            options.core_exchange_rate =
                Price::new(Asset::new(1, core), Asset::new(1, AssetId::new(1).unwrap()));
            options
        },
        fee: Asset::new(0, core),
        ..AssetCreateOperation::default()
    };
    let proposal_create_fees = fixture
        .db
        .current_fee_schedule()
        .get::<protocol::core::proposal::ProposalCreateFeeParams>()
        .expect("the default fee schedule has a proposal create fee")
        .clone();
    let mut prop = ProposalCreateOperation {
        fee_paying_account: alice_id,
        proposed_ops: vec![OpWrapper {
            op: Operation::AssetCreate(op_p.clone()),
        }],
        expiration_time: protocol::core::base::TimePointSec::new(
            fixture.head_block_time().sec_since_epoch() + 24 * 60 * 60,
        ),
        fee: Asset::new(
            (proposal_create_fees.fee + u64::from(proposal_create_fees.price_per_kbyte)) as i64,
            core,
        ),
        ..ProposalCreateOperation::default()
    };

    fixture.trx.operations.push(Operation::ProposalCreate(prop.clone()));
    fixture.set_fees();
    fixture.set_expiration();
    fixture.sign(&alice_private_key);
    fixture.push_transaction().unwrap();

    fixture.generate_block();

    // Sam can create asset ending in number after hf_620
    create_uia(&mut fixture, "NIKKEI225", sam_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    check!(has_asset(&fixture, "NIKKEI225"));

    // make sure other assets can still be created after hf_620
    create_uia(&mut fixture, "ALPHA2", alice_id, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    create_uia(
        &mut fixture,
        "ALPHA2.ONE",
        alice_id,
        IssuerPermissions::CHARGE_MARKET_FEE,
    )
    .unwrap();
    check!(has_asset(&fixture, "ALPHA2") && has_asset(&fixture, "ALPHA2.ONE"));

    // proposal to create asset ending in number will now be created
    // successfully as we are in > hf_620 time
    prop.expiration_time = protocol::core::base::TimePointSec::new(
        fixture.head_block_time().sec_since_epoch() + 3 * 24 * 60 * 60,
    );
    fixture.trx_clear();
    fixture.trx.operations.push(Operation::ProposalCreate(prop));
    fixture.set_fees();
    fixture.set_expiration();
    fixture.sign(&alice_private_key);
    fixture.push_transaction().unwrap();

    // assets with invalid characters should not be allowed
    let mut c: u8 = 0;
    loop {
        let (beginning, middle, end) = if (48..=57).contains(&c) {
            // numbers
            (false, true, true)
        } else if (65..=90).contains(&c) {
            // letters
            (true, true, true)
        } else {
            // everything else
            (false, false, false)
        };
        let ok = test_asset_char(&mut fixture, alice_id, c, beginning, middle, end);
        if !ok {
            let kind = if (48..=57).contains(&c) || (65..=90).contains(&c) {
                "good"
            } else {
                "bad"
            };
            parity_vectors::fail!("Failed on {kind} ASCII value {}", c);
        }
        c = c.wrapping_add(1);
        if c == 0 {
            break;
        }
    }
}
