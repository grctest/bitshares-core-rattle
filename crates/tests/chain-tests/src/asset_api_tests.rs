//! Port of `tests/tests/asset_api_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( asset_api_tests, database_fixture )`.
//! `graphene::app::asset_api( app )` is [`app_core::api::AssetApi`], and the
//! fixture's database is lent to the application for the call with
//! [`AppFixture::with_app`].
//!
//! `create_bitasset("USD", account_id_type())` uses the C++ fixture defaults of
//! [`create_bitasset_default`]; `create_account` without a key uses the
//! deterministic key of [`parity_vectors::keys::generate_public_key`].

use app_core::api::AssetApi;
use parity_vectors::keys;
use parity_vectors::{check, check_eq, graphene_require_throw, require_eq};
use protocol::asset::asset::Asset;
use protocol::types::ids::{AccountId, AssetId};

use crate::helpers::{create_bitasset_default, AppFixture};

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `asset_api_tests/asset_holders`: the holders of the core asset are returned
/// by descending balance.
#[test]
fn asset_holders() {
    let mut app_fixture = AppFixture::for_test("asset_holders", "asset_api_tests");
    let fixture = &mut app_fixture.fixture;

    // create an asset and some accounts
    create_bitasset_default(fixture, "USD", AccountId::default());
    let dan = fixture
        .create_account("dan", keys::generate_public_key("dan"))
        .unwrap();
    let bob = fixture
        .create_account("bob", keys::generate_public_key("bob"))
        .unwrap();
    let alice = fixture
        .create_account("alice", keys::generate_public_key("alice"))
        .unwrap();

    // send them some bts
    fixture
        .transfer(AccountId::default(), dan, core(100))
        .unwrap();
    fixture
        .transfer(AccountId::default(), alice, core(200))
        .unwrap();
    fixture
        .transfer(AccountId::default(), bob, core(300))
        .unwrap();

    // make call
    let core_id = AssetId::default().to_string();
    let holders = app_fixture
        .with_app(|app| AssetApi::new(app).get_asset_holders(&core_id, 0, 100))
        .unwrap();
    check_eq!(holders.len(), 4usize);

    // by now we can guarantee the order
    check!(holders[0].name == "committee-account");
    check!(holders[1].name == "bob");
    check!(holders[2].name == "alice");
    check!(holders[3].name == "dan");
}

/// `asset_api_tests/api_limit_get_asset_holders`: the configured limit is 250
/// (`api-limit-get-asset-holders`), so 260 throws and 210 does not.
#[test]
fn api_limit_get_asset_holders() {
    let mut app_fixture = AppFixture::for_test("api_limit_get_asset_holders", "asset_api_tests");
    let fixture = &mut app_fixture.fixture;

    // create an asset and some accounts
    create_bitasset_default(fixture, "USD", AccountId::default());
    let dan = fixture
        .create_account("dan", keys::generate_public_key("dan"))
        .unwrap();
    let bob = fixture
        .create_account("bob", keys::generate_public_key("bob"))
        .unwrap();
    let alice = fixture
        .create_account("alice", keys::generate_public_key("alice"))
        .unwrap();

    // send them some bts
    fixture
        .transfer(AccountId::default(), dan, core(100))
        .unwrap();
    fixture
        .transfer(AccountId::default(), alice, core(200))
        .unwrap();
    fixture
        .transfer(AccountId::default(), bob, core(300))
        .unwrap();

    // make call
    let core_id = AssetId::default().to_string();
    app_fixture.with_app(|app| {
        let asset_api = AssetApi::new(app);
        graphene_require_throw!(asset_api.get_asset_holders(&core_id, 0, 260));
        let holders = asset_api.get_asset_holders(&core_id, 0, 210).unwrap();
        require_eq!(holders.len(), 4usize);
    });
}
