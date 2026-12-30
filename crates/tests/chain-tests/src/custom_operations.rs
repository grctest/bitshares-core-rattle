//! Port of `tests/tests/custom_operations.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( custom_operation_tests, database_fixture )`.
//! The `custom_operations` plugin stores key/value pairs of an account when it
//! sees a `custom_operation` whose data is an `account_storage_map`; the C++
//! application runs that in the plugin's `onBlock`.
//!
//! In the port, `chain-core` has no evaluator for the plugin's custom
//! operations, so [`map_operation`] applies the map with the plugin's own
//! [`CustomGenericEvaluator`] right after pushing the operation (the same
//! state the C++ onBlock produces). The `get_storage_info` queries are the
//! plugin's [`plugin_custom_operations::storage_api::get_storage_info`], with
//! the application options of the test.

use app_core::plugin::PluginError;
use fc_base::variant::{ToVariant, Variant};
use fc_io::json;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check, check_eq, check_throw, require_eq};
use protocol::auth::compat::FlatMap;
use protocol::ops::common::CharVector;
use protocol::types::object_id::ObjectIdKind;
use protocol::core::operations::Operation;
use protocol::core::transaction::{PrecomputableTransaction, SignedTransaction, Transaction};
use protocol::ops::transfer::CustomOperation;
use protocol::asset::asset::Asset;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

use chain_core::account::AccountObject;
use chain_core::asset::AssetObject;
use chain_core::prelude::AbstractObject;

use plugin_custom_operations::custom_evaluators::CustomGenericEvaluator;
use plugin_custom_operations::custom_objects::{
    AccountStorageId, AccountStorageIndex, AccountStorageKind, AccountStorageObject,
};
use plugin_custom_operations::custom_operations::AccountStorageMap;
use plugin_custom_operations::storage_api::get_storage_info;

use crate::helpers::AppFixture;

/// The JSON text of a value, as `fc::json::to_string`.
fn json_text(value: &Variant) -> String {
    json::to_string(value).unwrap()
}

/// `map_operation(pairs, remove, catalog, account, pk, db)` of the C++ test:
/// push the custom operation and apply its storage map.
///
/// The C++ signs the transaction and pushes it with `~0`, which skips the
/// signature check, so no signature is made here.
#[allow(clippy::too_many_arguments)]
fn map_operation(
    fixture: &mut DatabaseFixture,
    pairs: &FlatMap<String, Option<String>>,
    remove: bool,
    catalog: &str,
    account: AccountId,
) {
    let store = AccountStorageMap {
        remove,
        catalog: catalog.to_string(),
        key_values: pairs.clone(),
    };
    let mut packed = fc_io::raw::pack(&store).unwrap();
    packed.insert(0, AccountStorageKind::TYPE);

    let op = CustomOperation {
        payer: account,
        data: CharVector(packed),
        ..CustomOperation::default()
    };
    let mut wrapped = Operation::Custom(op);
    // The C++ pushes with `~0`, which never validates the operation, so the
    // fee it computes from the (by then reset) schedule can be zero. The
    // port's push always validates the operation, and `custom_operation`
    // requires a positive fee, so the fee comes from the default schedule
    // that the test's `enable_fees()` installs.
    let schedule = protocol::asset::fee_schedule::FeeSchedule::get_default();
    schedule
        .set_fee_operation(
            &mut wrapped,
            &protocol::asset::asset::Price::unit_price(protocol::types::ids::AssetId::default()),
        )
        .unwrap();

    let mut trx = Transaction::default();
    parity_vectors::database_fixture::set_expiration(&fixture.db, &mut trx);
    trx.operations.push(wrapped);
    let precomputable = PrecomputableTransaction::new(SignedTransaction::new(trx, Vec::new()));
    fixture
        .db
        .push_transaction(&precomputable, SKIP_ALL)
        .unwrap();

    // The plugin's onBlock applies the map after the block is applied, so the
    // operation is included in a block first: the C++ tests call
    // `generate_block()` after every `map_operation`, and the helper does it
    // here. (Applying before the block would be undone by the block's pending
    // session reset.)
    fixture.generate_block();
    // The C++ visitor validates the map first and the plugin logs and drops a
    // failing one (a catalog that is empty or over 200 bytes).
    if store.validate().is_ok() {
        CustomGenericEvaluator::new(&mut fixture.db, account)
            .do_apply(&store)
            .unwrap();
    }
}

/// The `get_storage_info` query against the application options of the test.
#[allow(clippy::too_many_arguments)]
fn storage_info(
    app_fixture: &mut AppFixture,
    account: Option<&str>,
    catalog: Option<&str>,
    key: Option<&str>,
    limit: Option<u32>,
    start_id: Option<AccountStorageId>,
) -> Result<Vec<AccountStorageObject>, PluginError> {
    app_fixture.with_app(|app| {
        let options = app.get_options();
        app.with_chain_database(|db| {
            get_storage_info(db, &options, account, catalog, key, limit, start_id)
        })
        .expect("the application has a database")
    })
}

/// `custom_operation_tests/custom_operations_account_storage_map_test`: the
/// storage map API, its validation and its pagination.
#[test]
fn custom_operations_account_storage_map_test() {
    let mut app_fixture =
        AppFixture::for_test("custom_operations_account_storage_map_test", "custom_operation_tests");
    actors!(app_fixture.fixture, nathan, alice, robert, patty);

    // The plugin's plugin_startup registers its object index; start it here.
    app_fixture
        .fixture
        .db
        .add_index::<AccountStorageIndex>()
        .unwrap();

    app_fixture.fixture.enable_fees().unwrap();

    let init_balance: i64 = 10000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    app_fixture.fixture
        .transfer(AccountId::default(), nathan.id, Asset::new(init_balance, AssetId::default()))
        .unwrap();
    app_fixture.fixture
        .transfer(AccountId::default(), alice.id, Asset::new(init_balance, AssetId::default()))
        .unwrap();

    // The catalog is indexed, so it can't be too big (over
    // CUSTOM_OPERATIONS_MAX_KEY_SIZE is not allowed).
    let catalog = "a".repeat(201);
    let mut pairs: FlatMap<String, Option<String>> = FlatMap::new();
    pairs.set("key".to_string(), Some(json_text(&Variant::String("value".to_string()))));
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, nathan.id);

    let mut storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some(&catalog),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_nathan.len(), 0);

    // Keys are indexed, so they can't be too big either.
    let catalog = "whatever".to_string();
    let key = "a".repeat(201);
    pairs.clear();
    pairs.set(key, Some(json_text(&Variant::String("value".to_string()))));
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, nathan.id);

    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some(&catalog),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_nathan.len(), 0);

    // A map with a bad JSON value is not allowed.
    pairs.clear();
    pairs.set("key".to_string(), Some("value".to_string()));
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, nathan.id);

    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some(&catalog),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_nathan.len(), 0);

    // nathan adds key-value data to a settings catalog.
    let catalog = "settings".to_string();
    pairs.clear();
    pairs.set(
        "language".to_string(),
        Some(json_text(&Variant::String("en".to_string()))),
    );
    pairs.set(
        "image_url".to_string(),
        Some(json_text(&Variant::String(
            "http://some.image.url/img.jpg".to_string(),
        ))),
    );
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, nathan.id);

    {
        let index = app_fixture
            .fixture
            .db
            .get_index_type::<AccountStorageIndex>()
            .unwrap();
        check_eq!(index.indices().by_id.iter().count(), 2);
        let keys: Vec<_> = index.indices().by_account_catalog.keys().cloned().collect();
        check_eq!(keys[0].0, nathan.id);
        check_eq!(keys[0].1, "settings".to_string());
    }

    // Check nathan's stored data with the API.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("settings"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_nathan.len(), 2);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(storage_results_nathan[0].key, "image_url");
    check_eq!(
        storage_results_nathan[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://some.image.url/img.jpg"
    );
    check_eq!(storage_results_nathan[1].account.instance, 16);
    check_eq!(storage_results_nathan[1].key, "language");
    check_eq!(
        storage_results_nathan[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );

    // Edit some stuff and add new stuff.
    pairs.clear();
    pairs.set(
        "image_url".to_string(),
        Some(json_text(&Variant::String(
            "http://new.image.url/newimg.jpg".to_string(),
        ))),
    );
    pairs.set(
        "theme".to_string(),
        Some(json_text(&Variant::String("dark".to_string()))),
    );
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, nathan.id);

    // Check old and new stuff.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("settings"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_nathan.len(), 3);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(storage_results_nathan[0].key, "image_url");
    check_eq!(
        storage_results_nathan[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results_nathan[1].account.instance, 16);
    check_eq!(storage_results_nathan[1].key, "language");
    check_eq!(
        storage_results_nathan[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );
    check_eq!(storage_results_nathan[2].key, "theme");
    check_eq!(
        storage_results_nathan[2].value.as_ref().unwrap().value().as_string().unwrap(),
        "dark"
    );

    // Delete stuff from the storage.
    pairs.clear();
    pairs.set(
        "theme".to_string(),
        Some(json_text(&Variant::String("dark".to_string()))),
    );
    map_operation(&mut app_fixture.fixture, &pairs, true, &catalog, nathan.id);

    // theme is removed from the storage.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("settings"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_nathan.len(), 2);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(storage_results_nathan[0].key, "image_url");
    check_eq!(
        storage_results_nathan[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results_nathan[1].account.instance, 16);
    check_eq!(storage_results_nathan[1].key, "language");
    check_eq!(
        storage_results_nathan[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );

    // Delete stuff that is not there.
    pairs.clear();
    pairs.set(
        "nothere".to_string(),
        Some(json_text(&Variant::String("nothere".to_string()))),
    );
    map_operation(&mut app_fixture.fixture, &pairs, true, &catalog, nathan.id);

    // Nothing changes.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("settings"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_nathan.len(), 2);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(storage_results_nathan[0].key, "image_url");
    check_eq!(
        storage_results_nathan[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results_nathan[1].account.instance, 16);
    check_eq!(storage_results_nathan[1].key, "language");
    check_eq!(
        storage_results_nathan[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );

    // alice, duplicated keys in storage: only the second value is added.
    pairs.clear();
    let catalog = "random".to_string();
    pairs.set(
        "key1".to_string(),
        Some(json_text(&Variant::String("value1".to_string()))),
    );
    pairs.set(
        "key1".to_string(),
        Some(json_text(&Variant::String("value2".to_string()))),
    );
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, alice.id);

    let mut storage_results_alice = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("random"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_alice.len(), 1);
    check_eq!(storage_results_alice[0].account.instance, 17);
    check_eq!(storage_results_alice[0].key, "key1");
    check_eq!(
        storage_results_alice[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "value2"
    );

    // Add an object.
    pairs.clear();
    let catalog = "account_object".to_string();
    pairs.set(
        "nathan".to_string(),
        Some(json_text(
            &app_fixture.fixture.account(nathan.id).unwrap().to_variant(20).unwrap(),
        )),
    );
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, alice.id);

    storage_results_alice = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_alice.len(), 1);
    check_eq!(storage_results_alice[0].account.instance, 17);
    check_eq!(storage_results_alice[0].key, "nathan");
    check_eq!(
        storage_results_alice[0]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "nathan"
    );

    // Add 2 more objects.
    pairs.clear();
    let catalog = "account_object".to_string();
    pairs.set(
        "robert".to_string(),
        Some(json_text(
            &app_fixture.fixture.account(robert.id).unwrap().to_variant(20).unwrap(),
        )),
    );
    pairs.set(
        "patty".to_string(),
        Some(json_text(
            &app_fixture.fixture.account(patty.id).unwrap().to_variant(20).unwrap(),
        )),
    );
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, alice.id);

    storage_results_alice = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_alice.len(), 3);
    check_eq!(storage_results_alice[0].account.instance, 17);
    check_eq!(storage_results_alice[0].key, "nathan");
    check_eq!(
        storage_results_alice[0]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "nathan"
    );
    check_eq!(storage_results_alice[1].account.instance, 17);
    check_eq!(storage_results_alice[1].key, "patty");
    check_eq!(
        storage_results_alice[1]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "patty"
    );
    check_eq!(storage_results_alice[2].key, "robert");
    check_eq!(
        storage_results_alice[2]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "robert"
    );

    // alice adds key-value data to a settings catalog.
    let catalog = "settings".to_string();
    pairs.clear();
    pairs.set(
        "image_url".to_string(),
        Some(json_text(&Variant::String(
            "http://some.other.image.url/img.jpg".to_string(),
        ))),
    );
    map_operation(&mut app_fixture.fixture, &pairs, false, &catalog, alice.id);

    // Test the API limit config: the configured limit is 6.
    check_throw!(storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object"),
        None,
        Some(7),
        None
    ));

    // This does not throw.
    storage_results_alice = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object"),
        None,
        Some(6),
        None,
    )
    .unwrap();
    require_eq!(storage_results_alice.len(), 3);
    check_eq!(storage_results_alice[0].account.instance, 17);
    check_eq!(storage_results_alice[0].key, "nathan");
    check_eq!(
        storage_results_alice[0]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "nathan"
    );
    check_eq!(storage_results_alice[1].account.instance, 17);
    check_eq!(storage_results_alice[1].key, "patty");
    check_eq!(
        storage_results_alice[1]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "patty"
    );
    check_eq!(storage_results_alice[2].key, "robert");
    check_eq!(
        storage_results_alice[2]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "robert"
    );

    // Query by a wrong account.
    check_throw!(storage_info(
        &mut app_fixture,
        Some("alice1"),
        Some("account_object"),
        None,
        None,
        None
    ));
    // Query by account and key.
    check_throw!(storage_info(
        &mut app_fixture,
        Some("alice"),
        None,
        Some("patty"),
        None,
        None
    ));
    // Query by key only.
    check_throw!(storage_info(
        &mut app_fixture,
        None,
        None,
        Some("patty"),
        None,
        None
    ));

    // Query by account, catalog and key.
    let results = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object"),
        Some("alice1"),
        None,
        None,
    )
    .unwrap();
    check_eq!(results.len(), 0);

    let results = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object1"),
        Some("patty"),
        None,
        None,
    )
    .unwrap();
    check_eq!(results.len(), 0);

    storage_results_alice = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("account_object"),
        Some("patty"),
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_alice.len(), 1);
    check_eq!(storage_results_alice[0].key, "patty");
    check_eq!(
        storage_results_alice[0]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "patty"
    );

    // Query by account only.
    storage_results_alice =
        storage_info(&mut app_fixture, Some("alice"), None, None, None, None).unwrap();
    require_eq!(storage_results_alice.len(), 5);
    check_eq!(storage_results_alice[0].catalog, "random");
    check_eq!(storage_results_alice[0].key, "key1");
    check_eq!(
        storage_results_alice[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "value2"
    );
    check_eq!(storage_results_alice[1].catalog, "account_object");
    check_eq!(storage_results_alice[1].key, "nathan");
    check_eq!(
        storage_results_alice[1]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "nathan"
    );
    check_eq!(storage_results_alice[2].catalog, "account_object");
    check_eq!(storage_results_alice[2].key, "patty");
    check_eq!(
        storage_results_alice[2]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "patty"
    );
    check_eq!(storage_results_alice[3].catalog, "account_object");
    check_eq!(storage_results_alice[3].key, "robert");
    check_eq!(
        storage_results_alice[3]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "robert"
    );
    check_eq!(storage_results_alice[4].catalog, "settings");
    check_eq!(storage_results_alice[4].key, "image_url");
    check_eq!(
        storage_results_alice[4].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://some.other.image.url/img.jpg"
    );

    // Query by catalog only.
    let mut storage_results =
        storage_info(&mut app_fixture, None, Some("settings1"), None, None, None).unwrap();
    require_eq!(storage_results.len(), 0);

    storage_results =
        storage_info(&mut app_fixture, None, Some("settings"), None, None, None).unwrap();
    require_eq!(storage_results.len(), 3);
    check_eq!(storage_results[0].account.instance, 16);
    check_eq!(storage_results[0].key, "image_url");
    check_eq!(
        storage_results[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results[1].account.instance, 16);
    check_eq!(storage_results[1].key, "language");
    check_eq!(
        storage_results[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );
    check_eq!(storage_results[2].account.instance, 17);
    check_eq!(storage_results[2].key, "image_url");
    check_eq!(
        storage_results[2].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://some.other.image.url/img.jpg"
    );

    // Pagination
    storage_results =
        storage_info(&mut app_fixture, None, Some("settings"), None, Some(2), None).unwrap();
    require_eq!(storage_results.len(), 2);
    check_eq!(storage_results[0].account.instance, 16);
    check_eq!(storage_results[0].key, "image_url");
    check_eq!(
        storage_results[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results[1].account.instance, 16);
    check_eq!(storage_results[1].key, "language");
    check_eq!(
        storage_results[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );

    let storage_id = AccountStorageId::from_object_id(
        ObjectIdType::from(storage_results[1].base.id),
    )
    .unwrap();

    storage_results = storage_info(
        &mut app_fixture,
        None,
        Some("settings"),
        None,
        Some(2),
        Some(storage_id),
    )
    .unwrap();
    require_eq!(storage_results.len(), 2);
    check_eq!(storage_results[0].account.instance, 16);
    check_eq!(storage_results[0].key, "language");
    check_eq!(
        storage_results[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );
    check_eq!(storage_results[1].account.instance, 17);
    check_eq!(storage_results[1].key, "image_url");
    check_eq!(
        storage_results[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://some.other.image.url/img.jpg"
    );

    // Query by catalog and key.
    storage_results =
        storage_info(&mut app_fixture, None, Some("settings"), Some("test"), None, None).unwrap();
    require_eq!(storage_results.len(), 0);

    storage_results = storage_info(
        &mut app_fixture,
        None,
        Some("settings1"),
        Some("image_url"),
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results.len(), 0);

    storage_results = storage_info(
        &mut app_fixture,
        None,
        Some("settings"),
        Some("image_url"),
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results.len(), 2);
    check_eq!(storage_results[0].account.instance, 16);
    check_eq!(storage_results[0].key, "image_url");
    check_eq!(
        storage_results[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results[1].account.instance, 17);
    check_eq!(storage_results[1].key, "image_url");
    check_eq!(
        storage_results[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://some.other.image.url/img.jpg"
    );

    // Query all: the configured limit is the first page size.
    storage_results = storage_info(&mut app_fixture, None, None, None, None, None).unwrap();
    require_eq!(storage_results.len(), 6);
    check_eq!(storage_results[0].account.instance, 16);
    check_eq!(storage_results[0].catalog, "settings");
    check_eq!(storage_results[0].key, "image_url");
    check_eq!(
        storage_results[0].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://new.image.url/newimg.jpg"
    );
    check_eq!(storage_results[1].account.instance, 16);
    check_eq!(storage_results[1].catalog, "settings");
    check_eq!(storage_results[1].key, "language");
    check_eq!(
        storage_results[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "en"
    );
    check_eq!(storage_results[2].account.instance, 17);
    check_eq!(storage_results[2].catalog, "random");
    check_eq!(storage_results[2].key, "key1");
    check_eq!(
        storage_results[2].value.as_ref().unwrap().value().as_string().unwrap(),
        "value2"
    );
    check_eq!(storage_results[3].account.instance, 17);
    check_eq!(storage_results[3].catalog, "account_object");
    check_eq!(storage_results[3].key, "nathan");
    check_eq!(
        storage_results[3]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "nathan"
    );
    check_eq!(storage_results[4].account.instance, 17);
    check_eq!(storage_results[4].catalog, "account_object");
    check_eq!(storage_results[4].key, "patty");
    check_eq!(
        storage_results[4]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "patty"
    );
    check_eq!(storage_results[5].account.instance, 17);
    check_eq!(storage_results[5].catalog, "account_object");
    check_eq!(storage_results[5].key, "robert");
    check_eq!(
        storage_results[5]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "robert"
    );

    let storage_id = AccountStorageId::from_object_id(
        ObjectIdType::from(storage_results[5].base.id),
    )
    .unwrap();

    storage_results =
        storage_info(&mut app_fixture, None, None, None, None, Some(storage_id)).unwrap();
    require_eq!(storage_results.len(), 2); // the 2nd page
    check_eq!(storage_results[0].account.instance, 17);
    check_eq!(storage_results[0].catalog, "account_object");
    check_eq!(storage_results[0].key, "robert");
    check_eq!(
        storage_results[0]
            .value
            .as_ref()
            .unwrap()
            .value()
            .as_value::<AccountObject>(20)
            .unwrap()
            .name,
        "robert"
    );
    check_eq!(storage_results[1].account.instance, 17);
    check_eq!(storage_results[1].catalog, "settings");
    check_eq!(storage_results[1].key, "image_url");
    check_eq!(
        storage_results[1].value.as_ref().unwrap().value().as_string().unwrap(),
        "http://some.other.image.url/img.jpg"
    );
}

/// `custom_operation_tests/custom_operations_account_storage_list_test`: the
/// storage list API with account lists.
#[test]
fn custom_operations_account_storage_list_test() {
    let mut app_fixture = AppFixture::for_test(
        "custom_operations_account_storage_list_test",
        "custom_operation_tests",
    );
    actors!(app_fixture.fixture, nathan, alice, robert, patty);

    // The plugin's plugin_startup registers its object index; start it here.
    app_fixture
        .fixture
        .db
        .add_index::<AccountStorageIndex>()
        .unwrap();

    app_fixture.fixture.generate_block();
    app_fixture.fixture.enable_fees().unwrap();

    let init_balance: i64 = 10000 * protocol::types::config::BLOCKCHAIN_PRECISION as i64;
    app_fixture.fixture
        .transfer(AccountId::default(), nathan.id, Asset::new(init_balance, AssetId::default()))
        .unwrap();
    app_fixture.fixture
        .transfer(AccountId::default(), alice.id, Asset::new(init_balance, AssetId::default()))
        .unwrap();

    // The catalog is indexed, so it can't be too big.
    let catalog = "a".repeat(201);
    let mut accounts: FlatMap<String, Option<String>> = FlatMap::new();
    accounts.set(app_fixture.fixture.account(robert.id).unwrap().name.clone(), None);
    map_operation(&mut app_fixture.fixture, &accounts, false, &catalog, nathan.id);

    let mut storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some(&catalog),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_nathan.len(), 0);

    // This throws due to the API limit.
    check_throw!(storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some(&catalog),
        None,
        Some(120),
        None
    ));

    // Keys are indexed, so they can't be too big.
    let catalog = "whatever".to_string();
    let value = "a".repeat(201);
    accounts.clear();
    accounts.set(value, None);
    map_operation(&mut app_fixture.fixture, &accounts, false, &catalog, nathan.id);

    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some(&catalog),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_nathan.len(), 0);

    // nathan adds a list of accounts to storage.
    accounts.clear();
    accounts.set(app_fixture.fixture.account(alice.id).unwrap().name.clone(), None);
    accounts.set(app_fixture.fixture.account(robert.id).unwrap().name.clone(), None);
    let catalog = "contact_list".to_string();
    map_operation(&mut app_fixture.fixture, &accounts, false, &catalog, nathan.id);

    // Get the account list for nathan: alice and robert are there.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("contact_list"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_nathan.len(), 2);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(
        storage_results_nathan[0].key,
        app_fixture.fixture.account(alice.id).unwrap().name
    );
    check_eq!(storage_results_nathan[1].account.instance, 16);
    check_eq!(
        storage_results_nathan[1].key,
        app_fixture.fixture.account(robert.id).unwrap().name
    );

    // Add a value into an account list already there.
    accounts.clear();
    accounts.set(app_fixture.fixture.account(alice.id).unwrap().name.clone(), None);
    map_operation(&mut app_fixture.fixture, &accounts, false, &catalog, nathan.id);

    // Nothing changes.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("contact_list"),
        None,
        None,
        None,
    )
    .unwrap();
    require_eq!(storage_results_nathan.len(), 2);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(
        storage_results_nathan[0].key,
        app_fixture.fixture.account(alice.id).unwrap().name
    );
    check_eq!(storage_results_nathan[1].account.instance, 16);
    check_eq!(
        storage_results_nathan[1].key,
        app_fixture.fixture.account(robert.id).unwrap().name
    );

    // Delete alice from the list.
    accounts.clear();
    accounts.set(app_fixture.fixture.account(alice.id).unwrap().name.clone(), None);
    map_operation(&mut app_fixture.fixture, &accounts, true, &catalog, nathan.id);

    // alice is gone.
    storage_results_nathan = storage_info(
        &mut app_fixture,
        Some("nathan"),
        Some("contact_list"),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_nathan.len(), 1);
    check_eq!(storage_results_nathan[0].account.instance, 16);
    check_eq!(
        storage_results_nathan[0].key,
        app_fixture.fixture.account(robert.id).unwrap().name
    );

    // Duplicated accounts in the list: only one is inserted.
    accounts.clear();
    accounts.set(app_fixture.fixture.account(robert.id).unwrap().name.clone(), None);
    accounts.set(app_fixture.fixture.account(robert.id).unwrap().name.clone(), None);
    map_operation(&mut app_fixture.fixture, &accounts, false, &catalog, alice.id);

    let storage_results_alice = storage_info(
        &mut app_fixture,
        Some("alice"),
        Some("contact_list"),
        None,
        None,
        None,
    )
    .unwrap();
    check_eq!(storage_results_alice.len(), 1);
    check_eq!(storage_results_alice[0].account.instance, 17);
    check_eq!(
        storage_results_alice[0].key,
        app_fixture.fixture.account(robert.id).unwrap().name
    );
}
