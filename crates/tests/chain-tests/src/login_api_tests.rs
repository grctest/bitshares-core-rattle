//! Port of `tests/tests/login_api_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( login_api_tests, database_fixture )`.
//! `graphene::app::login_api( app )` is [`app_core::api::LoginApi`]; the cases
//! never touch the chain, only the application options, the api-access policy
//! and the plugin registry.
//!
//! `login_test` registers the `debug_witness` and `custom_operations` plugins
//! (as the C++ `init_options` does) and reads an api-access file. The C++ raw
//! JSON string missed the comma between `"custom_operations_api"` and
//! `"debug_api"`, which makes it invalid JSON; the port writes the intended
//! list of the ten APIs (the C++ assertions expect ten).
//!
//! `debug_api` is provided by the debug-witness plugin through an
//! application-level provider, so `login_api1.debug()` returns the same API
//! object via the plugin seam.

use std::rc::Rc;

use app_core::api::LoginApi;
use app_core::application::{Application, ApplicationOptions};
use parity_vectors::options::OptionValue;
use parity_vectors::{check, check_eq, require_throw};

use crate::helpers::application_options;

/// The api-access policy of `login_test`, with the ten APIs the C++ intends
/// (its raw string is missing the comma before `"debug_api"`).
///
/// The C++ file writes `permission_map` as an array of `[name, info]` pairs,
/// which is how fc's JSON renders a `std::map`; `app-core`'s
/// `ApiAccess::from_variant` reads a JSON object instead (an app-core
/// difference, reported), so the port uses the object form.
const API_ACCESS: &str = r#"{
    "permission_map" : {
        "bytemaster": {
            "password_hash_b64" : "9e9GF7ooXVb9k4BoSfNIPTelXeGOZ5DrgOYMj94elaY=",
            "password_salt_b64" : "INDdM6iCi/8=",
            "allowed_apis" : ["database_api", "network_broadcast_api", "history_api", "network_node_api",
                              "asset_api", "crypto_api", "block_api", "orders_api", "custom_operations_api",
                              "debug_api"]
        },
        "user2": {
            "password_hash_b64" : "myadjRISnFOWn2TTd91zqbY50q0w2j/oJGlcdQkUB0Y=",
            "password_salt_b64" : "Zb8JrQDKNIQ=",
            "allowed_apis" : ["history_api"]
        },
        "*": {
            "password_hash_b64" : "*",
            "password_salt_b64" : "*",
            "allowed_apis" : ["database_api", "network_broadcast_api", "history_api"]
        }
    }
}"#;

/// The application of a case: the fixture's options, the api-access file when
/// given, and, like the C++ `init_options`, the two plugins of `login_test`.
fn login_app(
    test_name: &str,
    api_access: Option<&str>,
) -> (Application, std::path::PathBuf) {
    let dir = parity_vectors::util::scratch_dir("login-api");
    let mut options = parity_vectors::options::fixture_options(test_name, "login_api_tests");
    if let Some(text) = api_access {
        let path = dir.join("api-access.json");
        std::fs::write(&path, text).unwrap();
        options.set_option(
            "api-access",
            OptionValue::Path(path.to_string_lossy().into_owned()),
        );
    }

    let app = Application::new();
    if api_access.is_some() {
        app.add_available_plugin(Box::new(
            plugin_custom_operations::custom_operations_plugin::CustomOperationsPlugin::new(&app),
        ));
        app.enable_plugin("custom_operations").unwrap();
        app.add_available_plugin(Box::new(
            plugin_debug_witness::debug_witness::DebugWitnessPlugin::new(
                app_core::plugin::ApplicationHandle::new(&app),
            ),
        ));
        app.enable_plugin("debug_witness").unwrap();
    }
    app.initialize(&dir, application_options(&options)).unwrap();
    (app, dir)
}

/// `login_api_tests/get_config_test`: the node info and the API limits come
/// from the options, and the config is only readable after login.
#[test]
fn get_config_test() {
    let (app, dir) = login_app("get_config_test", None);
    let default_opt = ApplicationOptions::get_default();
    let opt = app.get_options();

    let login_api1 = LoginApi::new(&app);

    check!(login_api1.get_info() == "Test API node");

    require_throw!(login_api1.get_config());

    login_api1.login(Some(""), Some("")).unwrap(); // */*
    let config = login_api1.get_config().unwrap();

    check_eq!(default_opt.api_limit_get_call_orders, config.api_limit_get_call_orders);
    check_eq!(opt.api_limit_get_call_orders, config.api_limit_get_call_orders);

    check_eq!(default_opt.api_limit_get_full_accounts_subscribe, 100u32);
    check_eq!(opt.api_limit_get_full_accounts_subscribe, 120u32);
    check_eq!(config.api_limit_get_full_accounts_subscribe, 120u32);

    std::fs::remove_dir_all(dir).ok();
}

/// `login_api_tests/login_test`: the allowed API sets follow the logged-in
/// user, and the API objects are cached across logins.
#[test]
fn login_test() {
    let (app, dir) = login_app("login_test", Some(API_ACCESS));
    let login_api1 = LoginApi::new(&app);

    check_eq!(login_api1.get_available_api_sets().len(), 0usize);
    require_throw!(login_api1.network_node());

    login_api1.login(Some(""), Some("")).unwrap(); // */*
    check_eq!(login_api1.get_available_api_sets().len(), 3usize);
    require_throw!(login_api1.network_node());
    let db_api1 = login_api1.database().unwrap();
    let his_api1 = login_api1.history().unwrap();
    let _nb_api1 = login_api1.network_broadcast().unwrap();

    login_api1
        .login(Some("user2"), Some("superpassword2"))
        .unwrap();
    check_eq!(login_api1.get_available_api_sets().len(), 1usize);
    require_throw!(login_api1.network_node());
    require_throw!(login_api1.database());
    let his_api2 = login_api1.history().unwrap();
    check!(Rc::ptr_eq(&his_api1, &his_api2));

    login_api1
        .login(Some("user2"), Some("superpassword3"))
        .unwrap(); // wrong password
    check_eq!(login_api1.get_available_api_sets().len(), 0usize);
    require_throw!(login_api1.network_node());
    require_throw!(login_api1.database());
    require_throw!(login_api1.history());

    login_api1
        .login(Some("bytemaster"), Some("looooooooooooooooongpassword"))
        .unwrap(); // wrong password
    check_eq!(login_api1.get_available_api_sets().len(), 0usize);
    require_throw!(login_api1.network_node());
    require_throw!(login_api1.database());
    require_throw!(login_api1.history());

    login_api1
        .login(Some("bytemaster"), Some("supersecret"))
        .unwrap();
    check_eq!(login_api1.get_available_api_sets().len(), 10usize);
    let _nn_api3 = login_api1.network_node().unwrap();
    let _db_api3 = login_api1.database().unwrap();
    let his_api3 = login_api1.history().unwrap();
    let _ord_api3 = login_api1.orders().unwrap();
    let _nb_api3 = login_api1.network_broadcast().unwrap();
    let _as_api3 = login_api1.asset().unwrap();
    let _cr_api3 = login_api1.crypto().unwrap();
    let _blk_api3 = login_api1.block().unwrap();
    let _co_api3 = login_api1.custom_operations().unwrap();
    let _dbg_api3 = login_api1.debug().unwrap();
    check!(Rc::ptr_eq(&his_api1, &his_api3));

    login_api1.logout();
    check_eq!(login_api1.get_available_api_sets().len(), 0usize);
    require_throw!(login_api1.network_node());
    require_throw!(login_api1.database());
    require_throw!(login_api1.history());

    login_api1
        .login(Some("bytemaster2"), Some("randompassword"))
        .unwrap(); // */*
    check_eq!(login_api1.get_available_api_sets().len(), 3usize);
    require_throw!(login_api1.network_node());
    let _db_api4 = login_api1.database().unwrap();
    let his_api4 = login_api1.history().unwrap();
    let _nb_api4 = login_api1.network_broadcast().unwrap();
    check!(Rc::ptr_eq(&his_api1, &his_api4));

    std::fs::remove_dir_all(dir).ok();
}
