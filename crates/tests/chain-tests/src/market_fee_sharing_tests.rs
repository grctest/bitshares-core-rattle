//! Port of `tests/tests/market_fee_sharing_tests.cpp`.

use parity_vectors::database_fixture::{AdditionalAssetOptions, DatabaseFixture};
use protocol::asset::asset::{Asset, Price};
use protocol::types::ids::AssetId;
use protocol::types::permissions::IssuerPermissions;

/// `market_fee_sharing_tests/issue_asset`: two issuers create fee-charging
/// UIAs and issue them.
#[test]
fn issue_asset() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test("issue_asset", "market_fee_sharing_tests");
    actors!(fixture, alice, bob, izzy, jill);
    for who in [alice.id, bob.id, izzy.id, jill.id] {
        fixture
            .fund(who, Asset::new(1_000_000, AssetId::default()))
            .unwrap();
    }

    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let izzycoin = fixture
        .create_user_issued_asset_with(
            "IZZYCOIN",
            izzy.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            10 * 100, // 10% in hundredths of a percent
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    let jillcoin = fixture
        .create_user_issued_asset_with(
            "JILLCOIN",
            jill.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    fixture.issue_uia(alice.id, Asset::new(100_000, izzycoin)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(100_000, jillcoin)).unwrap();
}

/// `market_fee_sharing_tests/create_vesting_balance_object_test`: only one
/// market-fee-sharing balance per account may exist.
#[test]
fn create_vesting_balance_object_test() {
    use chain_core::vesting::VestingBalanceType;
    use parity_vectors::actors;

    use crate::helpers::create_vesting_balance_object;

    let mut fixture =
        DatabaseFixture::for_test("create_vesting_balance_object_test", "market_fee_sharing_tests");
    actors!(fixture, actor);
    for kind in [
        VestingBalanceType::Unspecified,
        VestingBalanceType::Cashback,
        VestingBalanceType::Witness,
        VestingBalanceType::Worker,
    ] {
        create_vesting_balance_object(&mut fixture, actor.id, kind).unwrap();
        // Duplicates are fine for these types.
        create_vesting_balance_object(&mut fixture, actor.id, kind).unwrap();
    }
    create_vesting_balance_object(&mut fixture, actor.id, VestingBalanceType::MarketFeeSharing)
        .unwrap();
    // But not for the market-fee-sharing type.
    assert!(create_vesting_balance_object(
        &mut fixture,
        actor.id,
        VestingBalanceType::MarketFeeSharing
    )
    .is_err());
}

/// `market_fee_sharing_tests/accumulated_fees_before_hf_test`: a match
/// collects both assets' market fees.
///
/// The C++ `INVOKE(issue_asset)` setup is repeated here.
#[test]
fn accumulated_fees_before_hf_test() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("accumulated_fees_before_hf_test", "market_fee_sharing_tests");
    actors!(fixture, alice, bob, izzy, jill);
    for who in [alice.id, bob.id, izzy.id, jill.id] {
        fixture.fund(who, Asset::new(1_000_000, AssetId::default())).unwrap();
    }
    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let izzycoin = fixture
        .create_user_issued_asset_with(
            "IZZYCOIN", izzy.id, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 10 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    let jillcoin = fixture
        .create_user_issued_asset_with(
            "JILLCOIN", jill.id, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.issue_uia(alice.id, Asset::new(100_000, izzycoin)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(100_000, jillcoin)).unwrap();

    // Alice sells 100 IZZY for 300 JILL; Bob buys up to 200 IZZY for 3.5 JILL each.
    create_sell_order(&mut fixture, alice.id, Asset::new(100, izzycoin), Asset::new(300, jillcoin), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob.id, Asset::new(700, jillcoin), Asset::new(200, izzycoin), maximum_time(), Price::unit_price(AssetId::default()));

    // 100 IZZY and 300 JILL matched: 10 IZZY (10%) and 60 JILL (20%) fees.
    let fees = |fixture: &DatabaseFixture, asset: AssetId| {
        let dynamic_id = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().dynamic_asset_data_id;
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().accumulated_fees
    };
    assert_eq!(fees(&fixture, izzycoin), 10);
    assert_eq!(fees(&fixture, jillcoin), 60);
}

/// `update_asset(issuer, key, asset, reward_percent, whitelist, blacklist)`,
/// the helper defined in the C++ market-fee-sharing suite.
pub fn update_asset(
    fixture: &mut DatabaseFixture,
    issuer: protocol::types::ids::AccountId,
    key: &platform_crypto::ecc::PrivateKey,
    asset: protocol::types::ids::AssetId,
    reward_percent: u16,
    whitelist: protocol::asset::asset_ops::IdSet<protocol::types::ids::AccountKind>,
    blacklist: protocol::asset::asset_ops::IdSet<protocol::types::ids::AccountKind>,
) {
    try_update_asset(fixture, issuer, key, asset, reward_percent, whitelist, blacklist).unwrap()
}

/// [`update_asset`] with the error kept.
pub fn try_update_asset(
    fixture: &mut DatabaseFixture,
    issuer: protocol::types::ids::AccountId,
    key: &platform_crypto::ecc::PrivateKey,
    asset: protocol::types::ids::AssetId,
    reward_percent: u16,
    whitelist: protocol::asset::asset_ops::IdSet<protocol::types::ids::AccountKind>,
    blacklist: protocol::asset::asset_ops::IdSet<protocol::types::ids::AccountKind>,
) -> Result<(), chain_core::database::ChainError> {
    use protocol::asset::asset_ops::AssetUpdateOperation;
    use protocol::core::operations::Operation;

    let object = fixture
        .db
        .get::<chain_core::asset::AssetObject>(asset.to_object_id())
        .unwrap()
        .clone();
    let mut options = object.options.clone();
    options.extensions.value.reward_percent = Some(reward_percent);
    options.extensions.value.whitelist_market_fee_sharing = Some(whitelist);
    options.blacklist_authorities = blacklist;
    fixture.trx.operations = vec![Operation::AssetUpdate(AssetUpdateOperation {
        issuer,
        asset_to_update: asset,
        new_options: options,
        ..AssetUpdateOperation::default()
    })];
    fixture.set_fees();
    fixture.set_expiration();
    fixture.sign(key);
    fixture.push_transaction()?;
    fixture.trx_clear();
    Ok(())
}

/// `market_fee_sharing_tests/white_list_is_empty_test`.
#[test]
fn white_list_is_empty_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("white_list_is_empty_test", "market_fee_sharing_tests");
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, IdSet::new(), IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(200_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert!(get_market_fee_reward(&fixture, izzyregistrar, jcoin) > 0);
    assert!(get_market_fee_reward(&fixture, izzyreferrer, jcoin) > 0);
}

/// `market_fee_sharing_tests/white_list_contains_registrar_test`.
#[test]
fn white_list_contains_registrar_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("white_list_contains_registrar_test", "market_fee_sharing_tests");
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    let mut whitelist = IdSet::new();
    whitelist.insert(jill);
    whitelist.insert(izzyregistrar);
    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, whitelist, IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(200_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert!(get_market_fee_reward(&fixture, izzyregistrar, jcoin) > 0);
    assert!(get_market_fee_reward(&fixture, izzyreferrer, jcoin) > 0);
}

/// `market_fee_sharing_tests/white_list_contains_referrer_test`.
#[test]
fn white_list_contains_referrer_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("white_list_contains_referrer_test", "market_fee_sharing_tests");
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    let mut whitelist = IdSet::new();
    whitelist.insert(jill);
    whitelist.insert(izzyreferrer);
    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, whitelist, IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(200_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);
}

/// `market_fee_sharing_tests/white_list_doesnt_contain_registrar_test`.
#[test]
fn white_list_doesnt_contain_registrar_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("white_list_doesnt_contain_registrar_test", "market_fee_sharing_tests");
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    let mut whitelist = IdSet::new();
    whitelist.insert(jill);
    whitelist.insert(alice);
    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, whitelist, IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(200_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);
}

/// `market_fee_sharing_tests/set_reward_percent_to_100_after_hf1774`: after
/// hardfork 1774 the reward percent can be 100%.
#[test]
fn set_reward_percent_to_100_after_hf1774() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_1774_time;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::HUNDRED_PERCENT;
    use protocol::types::ids::AccountId;
    use protocol::types::permissions::IssuerPermissions;


    let mut fixture = DatabaseFixture::for_test("set_reward_percent_to_100_after_hf1774", "market_fee_sharing_tests");
    let issuer_key = keys::generate_private_key("issuer");
    let issuer = fixture.create_account("issuer", keys::public_key_of(&issuer_key)).unwrap();
    let usd = crate::helpers::create_uia(&mut fixture, "USD", issuer, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();

    fixture
        .generate_blocks_until(hardfork_core_1774_time(), true, SKIP_ALL)
        .unwrap();

    let reward_percent = HUNDRED_PERCENT as u16;
    let mut whitelist = IdSet::new();
    whitelist.insert(issuer);
    update_asset(&mut fixture, issuer, &issuer_key, usd, reward_percent, whitelist.clone(), IdSet::new());

    let options = fixture
        .db
        .get::<AssetObject>(usd.to_object_id())
        .unwrap()
        .options
        .extensions
        .value
        .clone();
    assert_eq!(options.reward_percent, Some(reward_percent));
    assert_eq!(options.whitelist_market_fee_sharing, Some(whitelist));
    let _ = AccountId::default();
}

/// `market_fee_sharing_tests/cannot_set_reward_percent_to_100_before_hf1774`.
#[test]
fn cannot_set_reward_percent_to_100_before_hf1774() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_1774_time;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::HUNDRED_PERCENT;
    use protocol::types::permissions::IssuerPermissions;


    let mut fixture = DatabaseFixture::for_test("cannot_set_reward_percent_to_100_before_hf1774", "market_fee_sharing_tests");
    let issuer_key = keys::generate_private_key("issuer");
    let issuer = fixture.create_account("issuer", keys::public_key_of(&issuer_key)).unwrap();
    let usd = crate::helpers::create_uia(&mut fixture, "USD", issuer, IssuerPermissions::CHARGE_MARKET_FEE).unwrap();
    let _ = Safe::new(0);
    let _ = AssetObject::default();

    let mut whitelist = IdSet::new();
    whitelist.insert(issuer);
    // Before hardfork 1774 the 100% reward percent is rejected.
    assert!(try_update_asset(&mut fixture, issuer, &issuer_key, usd, HUNDRED_PERCENT as u16, whitelist.clone(), IdSet::new()).is_err());

    // After it, the same update is accepted.
    fixture
        .generate_blocks_until(hardfork_core_1774_time(), true, SKIP_ALL)
        .unwrap();
    try_update_asset(&mut fixture, issuer, &issuer_key, usd, HUNDRED_PERCENT as u16, whitelist, IdSet::new()).unwrap();
}

/// `market_fee_sharing_tests/create_asset_with_reward_percent_of_100_after_hf1774`.
#[test]
fn create_asset_with_reward_percent_of_100_after_hf1774() {
    use chain_core::asset::AssetObject;
    use chain_core::hardfork::hardfork_core_1774_time;
    use parity_vectors::database_fixture::SKIP_ALL;
    use parity_vectors::keys;
    use protocol::types::config::HUNDRED_PERCENT;
    use protocol::types::permissions::IssuerPermissions;

    let mut fixture = DatabaseFixture::for_test("create_asset_with_reward_percent_of_100_after_hf1774", "market_fee_sharing_tests");
    let issuer_key = keys::generate_private_key("issuer");
    let issuer = fixture.create_account("issuer", keys::public_key_of(&issuer_key)).unwrap();
    fixture
        .generate_blocks_until(hardfork_core_1774_time(), true, SKIP_ALL)
        .unwrap();

    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let usd = fixture
        .create_user_issued_asset_with(
            "USD",
            issuer,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            0,
            {
                let mut additional = AdditionalAssetOptions::default();
                additional.value.reward_percent = Some(HUNDRED_PERCENT as u16);
                additional
            },
        )
        .unwrap();
    let options = fixture
        .db
        .get::<AssetObject>(usd.to_object_id())
        .unwrap()
        .options
        .extensions
        .value
        .clone();
    assert_eq!(options.reward_percent, Some(HUNDRED_PERCENT as u16));
}

/// `market_fee_sharing_tests/cannot_create_asset_with_reward_percent_of_100_before_hf1774`.
#[test]
fn cannot_create_asset_with_reward_percent_of_100_before_hf1774() {
    use parity_vectors::keys;
    use protocol::types::config::HUNDRED_PERCENT;
    use protocol::types::permissions::IssuerPermissions;

    let mut fixture = DatabaseFixture::for_test("cannot_create_asset_with_reward_percent_of_100_before_hf1774", "market_fee_sharing_tests");
    let issuer_key = keys::generate_private_key("issuer");
    let issuer = fixture.create_account("issuer", keys::public_key_of(&issuer_key)).unwrap();
    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let mut additional = AdditionalAssetOptions::default();
    additional.value.reward_percent = Some(HUNDRED_PERCENT as u16);
    // Before hardfork 1774 the 100% reward is rejected.
    assert!(fixture
        .create_user_issued_asset_with(
            "USD",
            issuer,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            0,
            additional,
        )
        .is_err());
}


/// `market_fee_sharing_tests/fee_shares_between_temp_acc_and_committee_acc_before_hf_1800`.
#[test]
fn fee_shares_between_temp_acc_and_committee_acc_before_hf_1800() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("fee_shares_between_temp_acc_and_committee_acc_before_hf_1800", "market_fee_sharing_tests");
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, IdSet::new(), IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(100_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, old, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin) > 0);
    assert!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin) > 0);
}


/// `market_fee_sharing_tests/fee_do_not_share_between_temp_acc_and_committee_acc_after_hf_1800`.
#[test]
fn fee_do_not_share_between_temp_acc_and_committee_acc_after_hf_1800() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("fee_do_not_share_between_temp_acc_and_committee_acc_after_hf_1800", "market_fee_sharing_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1800_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    // One more block: the shared-fee redirect checks head time >= the hardfork.
    fixture.generate_block();
    fixture.set_expiration();
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, IdSet::new(), IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(100_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, old, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin), 0);
    assert!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin) > 0);
}

/// `market_fee_sharing_tests/fee_shares_to_temp_referrer_before_hf_1800`.
#[test]
fn fee_shares_to_temp_referrer_before_hf_1800() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("fee_shares_to_temp_referrer_before_hf_1800", "market_fee_sharing_tests");
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, IdSet::new(), IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, tempregistrar, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(100_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, tmp, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin) > 0);
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin), 0);
    assert!(get_market_fee_reward(&fixture, tempregistrar, jcoin) > 0);
}

/// `market_fee_sharing_tests/fee_do_not_share_to_temp_referrer_after_hf_1800`.
#[test]
fn fee_do_not_share_to_temp_referrer_after_hf_1800() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("fee_do_not_share_to_temp_referrer_after_hf_1800", "market_fee_sharing_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1800_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    // One more block: the shared-fee redirect checks head time >= the hardfork.
    fixture.generate_block();
    fixture.set_expiration();
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jcoin, 2 * 100, IdSet::new(), IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, tempregistrar, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(100_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, tmp, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert_eq!(get_market_fee_reward(&fixture, protocol::types::config::TEMP_ACCOUNT, jcoin), 0);
    assert!(get_market_fee_reward(&fixture, protocol::types::config::COMMITTEE_ACCOUNT, jcoin) > 0);
    assert!(get_market_fee_reward(&fixture, tempregistrar, jcoin) > 0);
}

/// `market_fee_sharing_tests/create_vesting_balance_with_instant_vesting_policy_test`.
#[test]
fn create_vesting_balance_with_instant_vesting_policy_test() {
    use parity_vectors::actors;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        InstantVestingPolicyInitializer, VestingBalanceCreateOperation,
        VestingBalanceWithdrawOperation, VestingPolicyInitializer,
    };
    use protocol::types::ids::VestingBalanceId;

    let mut fixture = DatabaseFixture::for_test("create_vesting_balance_with_instant_vesting_policy_test", "market_fee_sharing_tests");
    actors!(fixture, alice);
    fixture.fund(alice.id, Asset::new(1_000_000, AssetId::default())).unwrap();

    let create = VestingBalanceCreateOperation {
        creator: alice.id,
        owner: alice.id,
        amount: Asset::new(100, AssetId::default()),
        policy: VestingPolicyInitializer::Instant(InstantVestingPolicyInitializer {}),
        ..VestingBalanceCreateOperation::default()
    };
    let vbo = match fixture.push_operation(Operation::VestingBalanceCreate(create)).unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => VestingBalanceId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };

    let withdraw = |fixture: &mut DatabaseFixture, amount: i64| {
        fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(
            VestingBalanceWithdrawOperation {
                vesting_balance: vbo,
                owner: alice.id,
                amount: Asset::new(amount, AssetId::default()),
                ..VestingBalanceWithdrawOperation::default()
            },
        )];
        fixture.set_expiration();
        fixture.push_transaction().map(|_| ())
    };
    // More than the balance.
    assert!(withdraw(&mut fixture, 101).is_err());
    // All of it.
    withdraw(&mut fixture, 100).unwrap();
    // Nothing is left.
    assert!(withdraw(&mut fixture, 1).is_err());
}

/// `market_fee_sharing_tests/create_vesting_balance_with_instant_vesting_policy_via_proposal_test`.
#[test]
fn create_vesting_balance_with_instant_vesting_policy_via_proposal_test() {
    use parity_vectors::actors;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        InstantVestingPolicyInitializer, VestingBalanceCreateOperation, VestingPolicyInitializer,
    };

    let mut fixture = DatabaseFixture::for_test("create_vesting_balance_with_instant_vesting_policy_via_proposal_test", "market_fee_sharing_tests");
    actors!(fixture, actor);
    fixture.fund(actor.id, Asset::new(1_000_000, AssetId::default())).unwrap();
    let create = VestingBalanceCreateOperation {
        creator: actor.id,
        owner: actor.id,
        amount: Asset::new(100, AssetId::default()),
        policy: VestingPolicyInitializer::Instant(InstantVestingPolicyInitializer {}),
        ..VestingBalanceCreateOperation::default()
    };
    // The proposal is created and pushed.
    crate::helpers::try_propose(&mut fixture, Operation::VestingBalanceCreate(create), actor.id)
        .unwrap();
}

/// `market_fee_sharing_tests/possibility_to_set_100_reward_percent_after_hf1774`.
#[test]
fn possibility_to_set_100_reward_percent_after_hf1774() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::Price;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("possibility_to_set_100_reward_percent_after_hf1774", "market_fee_sharing_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1774_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    // One more block: the reward-percent gate checks head time >= the hardfork.
    fixture.generate_block();
    fixture.set_expiration();
    let mut make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (jill, jill_key) = make(&mut fixture, "jill");
    let (izzyregistrar, _) = make(&mut fixture, "izzyregistrar");
    let (izzyreferrer, _) = make(&mut fixture, "izzyreferrer");
    let (tempregistrar, _) = make(&mut fixture, "tempregistrar");
    for who in [izzyregistrar, izzyreferrer, tempregistrar] {
        upgrade_to_lifetime_member(&mut fixture, who);
    }

    let price = Price::new(
        protocol::asset::asset::Asset::new(1, AssetId::new(1).unwrap()),
        protocol::asset::asset::Asset::new(1, AssetId::default()),
    );
    let jcoin = fixture
        .create_user_issued_asset_with(
            "JCOIN",
            jill,
            IssuerPermissions::CHARGE_MARKET_FEE,
            price,
            2,
            20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    let mut create_with = |fixture: &mut DatabaseFixture, name: &str, registrar, referrer| {
        let key = keys::generate_private_key(name);
        fixture
            .create_account_with(name, registrar, referrer, 50, keys::public_key_of(&key))
            .unwrap()
    };
    let alice = create_with(&mut fixture, "alice", izzyregistrar, izzyreferrer);
    let bob = create_with(&mut fixture, "bob", izzyregistrar, izzyreferrer);
    let old = create_with(&mut fixture, "old", TEMP_ACCOUNT, COMMITTEE_ACCOUNT);
    let tmp = create_with(&mut fixture, "tmp", tempregistrar, TEMP_ACCOUNT);

    fixture.issue_uia(alice, Asset::new(20_000_000, jcoin)).unwrap();
    for who in [alice, bob, old, tmp, izzyregistrar, izzyreferrer, tempregistrar] {
        fixture
            .transfer(protocol::types::ids::AccountId::default(), who, Asset::new(1000, AssetId::default()))
            .unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jcoin, 100 * 100, IdSet::new(), IdSet::new());
    assert_eq!(get_market_fee_reward(&fixture, izzyregistrar, jcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, izzyreferrer, jcoin), 0);

    // Alice and Bob match.
    create_sell_order(&mut fixture, alice, Asset::new(100_000, jcoin), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, Asset::new(1, AssetId::default()), Asset::new(100_000, jcoin), maximum_time(), Price::unit_price(AssetId::default()));

    let _ = old;
    let _ = tmp;
    let _ = fixture.db.get::<AssetObject>(jcoin.to_object_id()).unwrap();
    assert!(get_market_fee_reward(&fixture, izzyregistrar, jcoin) > 0);
    assert!(get_market_fee_reward(&fixture, izzyreferrer, jcoin) > 0);

    // JCOIN has a 20% market fee; all of it is split between the registrar
    // and the referrer.
    let acc_rewards = get_market_fee_reward(&fixture, izzyregistrar, jcoin)
        + get_market_fee_reward(&fixture, izzyreferrer, jcoin);
    assert_eq!(acc_rewards, 100_000 * (20 * 100) / 10_000);
    let alice_object = fixture.db.get::<chain_core::account::AccountObject>(alice.to_object_id()).unwrap().clone();
    assert_eq!(
        get_market_fee_reward(&fixture, izzyreferrer, jcoin),
        acc_rewards * i64::from(alice_object.referrer_rewards_percentage) / 10_000
    );
}

/// `market_fee_sharing_tests/asset_claim_reward_test`: a referrer withdraws
/// part of the market-fee vesting balance.
#[test]
fn asset_claim_reward_test() {
    use chain_core::asset::AssetObject;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::IdSet;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::VestingBalanceWithdrawOperation;
    use protocol::types::ids::{AccountId, AssetId, VestingBalanceId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{create_sell_order, get_market_fee_reward, upgrade_to_lifetime_member};

    let mut fixture = DatabaseFixture::for_test("asset_claim_reward_test", "market_fee_sharing_tests");
    let jill_key = keys::generate_private_key("jill");
    let izzy_key = keys::generate_private_key("izzy");
    let jill = fixture.create_account("jill", keys::public_key_of(&jill_key)).unwrap();
    let izzy = fixture.create_account("izzy", keys::public_key_of(&izzy_key)).unwrap();
    upgrade_to_lifetime_member(&mut fixture, izzy);

    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let jillcoin = fixture
        .create_user_issued_asset_with("JCOIN", jill, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 20 * 100, AdditionalAssetOptions::default())
        .unwrap();
    let jillcoin_object = fixture.db.get::<AssetObject>(jillcoin.to_object_id()).unwrap().clone();

    let make = |fixture: &mut DatabaseFixture, name: &str| {
        let key = keys::generate_private_key(name);
        let id = fixture.create_account_with(name, izzy, izzy, 50, keys::public_key_of(&key)).unwrap();
        (id, key)
    };
    let (alice, _) = make(&mut fixture, "alice");
    let (bob, _) = make(&mut fixture, "bob");

    fixture.issue_uia(alice, jillcoin_object.amount(20_000_000)).unwrap();
    for who in [alice, bob, izzy] {
        fixture.transfer(AccountId::default(), who, Asset::new(1000, AssetId::default())).unwrap();
    }

    update_asset(&mut fixture, jill, &jill_key, jillcoin, 2 * 100, IdSet::new(), IdSet::new());

    create_sell_order(&mut fixture, alice, jillcoin_object.amount(200_000), Asset::new(1, AssetId::default()), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, Asset::new(1, AssetId::default()), jillcoin_object.amount(100_000), maximum_time(), Price::unit_price(AssetId::default()));

    let izzy_reward = get_market_fee_reward(&fixture, izzy, jillcoin);
    let izzy_balance = fixture.db.get_balance(izzy, jillcoin).unwrap().amount.get();
    assert!(izzy_reward > 0);

    // Claim 3 from the market fee vesting balance (id 0) of izzy.
    let amount_to_claim = 3i64;
    let mut withdraw = VestingBalanceWithdrawOperation {
        vesting_balance: VestingBalanceId::default(),
        owner: izzy,
        amount: jillcoin_object.amount(amount_to_claim),
        ..VestingBalanceWithdrawOperation::default()
    };
    let fee = fixture.db.current_fee_schedule().calculate_fee_operation(&Operation::VestingBalanceWithdraw(withdraw.clone())).unwrap();
    withdraw.fee = fee;
    fixture.trx.operations = vec![Operation::VestingBalanceWithdraw(withdraw)];
    fixture.set_expiration();
    fixture.sign(&izzy_key);
    fixture.push_transaction().unwrap();

    assert_eq!(fixture.db.get_balance(izzy, jillcoin).unwrap().amount.get(), izzy_balance + amount_to_claim);
    assert_eq!(get_market_fee_reward(&fixture, izzy, jillcoin), izzy_reward - amount_to_claim);
}


/// The blacklist pieces of `white_list_asset_rewards_test`, asserted
/// separately.
#[test]
fn blacklist_updates_both_sets() {
    use chain_core::account::AccountObject;
    use chain_core::asset::AssetObject;
    use chain_core::db_market::is_authorized_asset;
    use parity_vectors::actors;
    use parity_vectors::keys;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        add_account_to_blacklist, asset_update_blacklist_authority, upgrade_to_lifetime_member,
    };

    let mut fixture = DatabaseFixture::for_test("blacklist_updates_both_sets", "market_fee_sharing_tests");
    actors!(fixture, izzy, bob);
    upgrade_to_lifetime_member(&mut fixture, izzy.id);
    let price = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    let coin = fixture
        .create_user_issued_asset_with("IZZYCOIN", izzy.id, IssuerPermissions::CHARGE_MARKET_FEE | IssuerPermissions::WHITE_LIST, price, 0, 0, AdditionalAssetOptions::default())
        .unwrap();

    asset_update_blacklist_authority(&mut fixture, izzy.id, coin, izzy.id);
    let asset = fixture.db.get::<AssetObject>(coin.to_object_id()).unwrap().clone();
    assert!(asset.options.blacklist_authorities.contains(&izzy.id), "the asset authority was not set");

    add_account_to_blacklist(&mut fixture, izzy.id, bob.id);
    let account = fixture.db.get::<AccountObject>(bob.id.to_object_id()).unwrap().clone();
    assert!(account.blacklisting_accounts.contains(&izzy.id), "the account listing was not set");

    assert!(!is_authorized_asset(&fixture.db, &account, &asset));
}

/// `market_fee_sharing_tests/white_list_asset_rewards_test`: a blacklisted
/// registrar or referrer gets no market-fee reward.
#[test]
fn white_list_asset_rewards_test() {
    use chain_core::account::AccountObject;
    use chain_core::asset::AssetObject;
    use chain_core::db_market::is_authorized_asset;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::ids::{AccountId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{
        add_account_to_blacklist, asset_update_blacklist_authority, create_sell_order,
        get_market_fee_reward, upgrade_to_lifetime_member,
    };

    let mut fixture = DatabaseFixture::for_test("white_list_asset_rewards_test", "market_fee_sharing_tests");
    actors!(fixture, aliceregistrar, bobregistrar, alicereferrer, bobreferrer, izzy, jill);
    for who in [&aliceregistrar, &bobregistrar, &alicereferrer, &bobreferrer, &izzy, &jill] {
        upgrade_to_lifetime_member(&mut fixture, who.id);
    }
    let account_key = |name: &str| keys::public_key_of(&keys::generate_private_key(name));
    let alice = fixture.create_account_with("alice", aliceregistrar.id, alicereferrer.id, 20 * 100, account_key("alice")).unwrap();
    let bob = fixture.create_account_with("bob", bobregistrar.id, bobreferrer.id, 20 * 100, account_key("bob")).unwrap();
    for who in [alice, bob, izzy.id, jill.id] {
        fixture.fund(who, Asset::new(1_000_000, AssetId::default())).unwrap();
    }

    let price = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    let izzycoin = fixture.create_user_issued_asset_with("IZZYCOIN", izzy.id, IssuerPermissions::CHARGE_MARKET_FEE | IssuerPermissions::WHITE_LIST, price, 0, 10 * 100, AdditionalAssetOptions::default()).unwrap();
    let jillcoin = fixture.create_user_issued_asset_with("JILLCOIN", jill.id, IssuerPermissions::CHARGE_MARKET_FEE | IssuerPermissions::WHITE_LIST, price, 0, 20 * 100, AdditionalAssetOptions::default()).unwrap();
    let izzy_object = fixture.db.get::<AssetObject>(izzycoin.to_object_id()).unwrap().clone();
    let jill_object = fixture.db.get::<AssetObject>(jillcoin.to_object_id()).unwrap().clone();
    fixture.issue_uia(alice, izzy_object.amount(200_000)).unwrap();
    fixture.issue_uia(bob, jill_object.amount(200_000)).unwrap();

    let izzy_key = parity_vectors::keys::generate_private_key("izzy-signer");
    let jill_key = parity_vectors::keys::generate_private_key("jill-signer");
    update_asset(&mut fixture, izzy.id, &izzy_key, izzycoin, 50 * 100, IdSet::new(), IdSet::new());
    update_asset(&mut fixture, jill.id, &jill_key, jillcoin, 50 * 100, IdSet::new(), IdSet::new());

    // Blacklist bobreferrer for IZZYCOIN, aliceregistrar for JILLCOIN.
    asset_update_blacklist_authority(&mut fixture, izzy.id, izzycoin, izzy.id);
    add_account_to_blacklist(&mut fixture, izzy.id, bobreferrer.id);
    asset_update_blacklist_authority(&mut fixture, jill.id, jillcoin, jill.id);
    add_account_to_blacklist(&mut fixture, jill.id, aliceregistrar.id);

    // Fresh objects: the options and listings changed above.
    let izzy_object = fixture.db.get::<AssetObject>(izzycoin.to_object_id()).unwrap().clone();
    let jill_object = fixture.db.get::<AssetObject>(jillcoin.to_object_id()).unwrap().clone();
    let bobreferrer_object = fixture.db.get::<AccountObject>(bobreferrer.id.to_object_id()).unwrap().clone();
    let aliceregistrar_object = fixture.db.get::<AccountObject>(aliceregistrar.id.to_object_id()).unwrap().clone();
    assert!(!is_authorized_asset(&fixture.db, &bobreferrer_object, &izzy_object));
    assert!(!is_authorized_asset(&fixture.db, &aliceregistrar_object, &jill_object));

    // Alice sells 1000 IZZY for 1500 JILL; Bob buys them.
    create_sell_order(&mut fixture, alice, izzy_object.amount(1000), jill_object.amount(1500), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, jill_object.amount(1500), izzy_object.amount(1000), maximum_time(), Price::unit_price(AssetId::default()));

    assert!(get_market_fee_reward(&fixture, bobregistrar.id, izzycoin) > 0);
    assert_eq!(get_market_fee_reward(&fixture, bobreferrer.id, izzycoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, aliceregistrar.id, jillcoin), 0);
    assert_eq!(get_market_fee_reward(&fixture, alicereferrer.id, jillcoin), 0);
}




/// The funding helper moves the requested amount.
#[test]
fn funding_an_actor_gives_the_amount() {
    use parity_vectors::actors;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("funding_an_actor_gives_the_amount", "market_fee_sharing_tests");
    actors!(fixture, alice);
    let before = fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get();
    fixture.fund(alice.id, Asset::new(1_000_000, AssetId::default())).unwrap();
    let after = fixture.db.get_balance(alice.id, AssetId::default()).unwrap().amount.get();
    assert_eq!(after - before, 1_000_000, "before {before} after {after}");
}



/// Which authorities receive the market fee of a matched IZZY trade.
#[test]
fn asset_rewards_test() {
    use chain_core::account::AccountObject;
    use chain_core::asset::AssetObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use parity_vectors::keys;
    use protocol::asset::asset::{Price, PriceFeed};
    use protocol::asset::asset_ops::IdSet;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;

    use crate::helpers::{
        borrow, create_sell_order, get_market_fee_reward, publish_feed,
        update_feed_producers, upgrade_to_lifetime_member,
    };

    let mut fixture = DatabaseFixture::for_test("asset_rewards_test", "market_fee_sharing_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1774_time(), true, parity_vectors::database_fixture::SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, registrar, referrer, izzy);
    for who in [&registrar, &referrer] {
        upgrade_to_lifetime_member(&mut fixture, who.id);
    }
    let key = |name: &str| keys::public_key_of(&keys::generate_private_key(name));
    let alice = fixture.create_account_with("alice", registrar.id, referrer.id, 100, key("alice")).unwrap();
    let bob = fixture.create_account_with("bob", registrar.id, referrer.id, 100, key("bob")).unwrap();
    let core = |x: i64| Asset::new(x * 100_000, AssetId::default());
    fixture.fund(alice, core(1_000_000)).unwrap();
    fixture.fund(bob, core(1_000_000)).unwrap();

    let izzycoin = fixture
        .create_bitasset("IZZYCOIN", izzy.id, 10 * 100, protocol::types::permissions::IssuerPermissions::CHARGE_MARKET_FEE, 5, AssetId::default(), Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    let izzy_object = fixture.db.get::<AssetObject>(izzycoin.to_object_id()).unwrap().clone();
    let izzy_key = parity_vectors::keys::generate_private_key("izzy-signer");
    update_asset(&mut fixture, izzy.id, &izzy_key, izzycoin, 100 * 100, IdSet::new(), IdSet::new());
    update_feed_producers(&mut fixture, izzycoin, &[izzy.id]);
    let mut feed = PriceFeed::default();
    feed.settlement_price = Price::new(izzy_object.amount(1), core(100));
    publish_feed(&mut fixture, izzycoin, izzy.id, &feed, None);

    fixture.enable_fees().unwrap();
    assert!(borrow(&mut fixture, alice, izzy_object.amount(1500), core(600_000)).is_some());
    create_sell_order(&mut fixture, alice, izzy_object.amount(1000), core(1500), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob, core(1500), izzy_object.amount(1000), maximum_time(), Price::unit_price(AssetId::default()));

    let alice_object = fixture.db.get::<AccountObject>(alice.to_object_id()).unwrap().clone();
    let bob_object = fixture.db.get::<AccountObject>(bob.to_object_id()).unwrap().clone();
    let report = (
        get_market_fee_reward(&fixture, alice_object.registrar, izzycoin),
        get_market_fee_reward(&fixture, alice_object.referrer, izzycoin),
        get_market_fee_reward(&fixture, bob_object.registrar, izzycoin),
        get_market_fee_reward(&fixture, bob_object.referrer, izzycoin),
    );
    // The IZZY market fee (10% of 1000) at the 100% reward percent, charged
    // once to each side of the trade.
    let market_fee = 1000 * 10 / 100;
    let reward = market_fee * 100 / 100;
    let alice_reward = report.0 + report.1;
    let bob_reward = report.2 + report.3;
    assert_eq!(alice_reward, reward, "{report:?}");
    assert_eq!(bob_reward, reward, "{report:?}");
    assert_eq!(
        reward * i64::from(bob_object.referrer_rewards_percentage) / 10_000,
        report.3
    );
}

/// `market_fee_sharing_tests/create_asset_via_proposal_test`.
#[test]
fn create_asset_via_proposal_test() {
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::AdditionalAssetOptions;
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    let mut fixture = DatabaseFixture::for_test("create_asset_via_proposal_test", "market_fee_sharing_tests");
    actors!(fixture, issuer);
    let price = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    let mut create = AssetCreateOperation {
        issuer: issuer.id,
        symbol: "ASSET".to_string(),
        precision: 2,
        ..AssetCreateOperation::default()
    };
    create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.core_exchange_rate = price;
    create.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    let mut options = AdditionalAssetOptions::default();
    options.value.reward_percent = Some(100);
    let mut whitelist = protocol::asset::asset_ops::IdSet::new();
    whitelist.insert(issuer.id);
    options.value.whitelist_market_fee_sharing = Some(whitelist);
    create.common_options.extensions.value = options.value;

    crate::helpers::try_propose(&mut fixture, Operation::AssetCreate(create), issuer.id).unwrap();
}

/// `market_fee_sharing_tests/update_asset_via_proposal_test`.
#[test]
fn update_asset_via_proposal_test() {
    use chain_core::asset::AssetObject;
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset_ops::{AssetCreateOperation, AssetUpdateOperation};
    use protocol::core::operations::Operation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    let mut fixture = DatabaseFixture::for_test("update_asset_via_proposal_test", "market_fee_sharing_tests");
    actors!(fixture, issuer);
    let price = Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default()));
    let mut create = AssetCreateOperation::default();
    create.issuer = issuer.id;
    create.symbol = "ASSET".to_string();
    create.precision = 2;
    create.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
    create.common_options.core_exchange_rate = price;
    create.common_options.flags = IssuerPermissions::CHARGE_MARKET_FEE;
    let asset = match fixture.push_operation(Operation::AssetCreate(create)).unwrap() {
        protocol::core::base::OperationResult::ObjectId(id) => AssetId::from_object_id(id).unwrap(),
        other => panic!("expected an object id, got {other:?}"),
    };

    let object = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().clone();
    let mut options = object.options.clone();
    options.extensions.value.reward_percent = Some(100);
    let mut whitelist = protocol::asset::asset_ops::IdSet::new();
    whitelist.insert(issuer.id);
    options.extensions.value.whitelist_market_fee_sharing = Some(whitelist);
    let update = AssetUpdateOperation {
        issuer: issuer.id,
        asset_to_update: asset,
        new_options: options,
        ..AssetUpdateOperation::default()
    };
    crate::helpers::try_propose(&mut fixture, Operation::AssetUpdate(update), issuer.id).unwrap();
}

/// `market_fee_sharing_tests/accumulated_fees_after_hf_test`: a match
/// collects both assets' market fees.
///
/// The C++ `INVOKE(issue_asset)` setup is repeated here.
#[test]
fn accumulated_fees_after_hf_test() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("accumulated_fees_after_hf_test", "market_fee_sharing_tests");
    actors!(fixture, alice, bob, izzy, jill);
    for who in [alice.id, bob.id, izzy.id, jill.id] {
        fixture.fund(who, Asset::new(1_000_000, AssetId::default())).unwrap();
    }
    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let izzycoin = fixture
        .create_user_issued_asset_with(
            "IZZYCOIN", izzy.id, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 10 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    let jillcoin = fixture
        .create_user_issued_asset_with(
            "JILLCOIN", jill.id, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.issue_uia(alice.id, Asset::new(100_000, izzycoin)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(100_000, jillcoin)).unwrap();

    // Alice sells 100 IZZY for 300 JILL; Bob buys up to 200 IZZY for 3.5 JILL each.
    create_sell_order(&mut fixture, alice.id, Asset::new(100, izzycoin), Asset::new(300, jillcoin), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob.id, Asset::new(700, jillcoin), Asset::new(200, izzycoin), maximum_time(), Price::unit_price(AssetId::default()));

    // 100 IZZY and 300 JILL matched: 10 IZZY (10%) and 60 JILL (20%) fees.
    let fees = |fixture: &DatabaseFixture, asset: AssetId| {
        let dynamic_id = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().dynamic_asset_data_id;
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().accumulated_fees
    };
    assert_eq!(fees(&fixture, izzycoin), 10);
    assert_eq!(fees(&fixture, jillcoin), 60);
}

/// `market_fee_sharing_tests/accumulated_fees_with_additional_options_after_hf_test`: a match
/// collects both assets' market fees.
///
/// The C++ `INVOKE(issue_asset)` setup is repeated here.
#[test]
fn accumulated_fees_with_additional_options_after_hf_test() {
    use chain_core::asset::{AssetDynamicDataObject, AssetObject};
    use parity_vectors::actors;
    use parity_vectors::database_fixture::maximum_time;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::create_sell_order;

    let mut fixture =
        DatabaseFixture::for_test("accumulated_fees_with_additional_options_after_hf_test", "market_fee_sharing_tests");
    actors!(fixture, alice, bob, izzy, jill);
    for who in [alice.id, bob.id, izzy.id, jill.id] {
        fixture.fund(who, Asset::new(1_000_000, AssetId::default())).unwrap();
    }
    let price = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let izzycoin = fixture
        .create_user_issued_asset_with(
            "IZZYCOIN", izzy.id, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 10 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    let jillcoin = fixture
        .create_user_issued_asset_with(
            "JILLCOIN", jill.id, IssuerPermissions::CHARGE_MARKET_FEE, price, 2, 20 * 100,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.issue_uia(alice.id, Asset::new(100_000, izzycoin)).unwrap();
    fixture.issue_uia(bob.id, Asset::new(100_000, jillcoin)).unwrap();

    // A zero reward percent is set on both assets.
    let jill_key = parity_vectors::keys::generate_private_key("jill-signer");
    let izzy_key = parity_vectors::keys::generate_private_key("izzy-signer");
    update_asset(&mut fixture, jill.id, &jill_key, jillcoin, 0, protocol::asset::asset_ops::IdSet::new(), protocol::asset::asset_ops::IdSet::new());
    update_asset(&mut fixture, izzy.id, &izzy_key, izzycoin, 0, protocol::asset::asset_ops::IdSet::new(), protocol::asset::asset_ops::IdSet::new());

    // Alice sells 100 IZZY for 300 JILL; Bob buys up to 200 IZZY for 3.5 JILL each.
    create_sell_order(&mut fixture, alice.id, Asset::new(100, izzycoin), Asset::new(300, jillcoin), maximum_time(), Price::unit_price(AssetId::default()));
    create_sell_order(&mut fixture, bob.id, Asset::new(700, jillcoin), Asset::new(200, izzycoin), maximum_time(), Price::unit_price(AssetId::default()));

    // 100 IZZY and 300 JILL matched: 10 IZZY (10%) and 60 JILL (20%) fees.
    let fees = |fixture: &DatabaseFixture, asset: AssetId| {
        let dynamic_id = fixture.db.get::<AssetObject>(asset.to_object_id()).unwrap().dynamic_asset_data_id;
        fixture.db.get::<AssetDynamicDataObject>(dynamic_id.to_object_id()).unwrap().accumulated_fees
    };
    assert_eq!(fees(&fixture, izzycoin), 10);
    assert_eq!(fees(&fixture, jillcoin), 60);
}
