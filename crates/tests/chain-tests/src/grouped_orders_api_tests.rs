//! Port of `tests/tests/grouped_orders_api_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( grouped_orders_api_tests, database_fixture )`.
//! The case enables the `grouped_orders` plugin and calls its `orders_api`.
//! The port starts [`GroupedOrdersPlugin`] on the fixture's database inside
//! [`AppFixture::with_app`], then calls
//! [`plugin_grouped_orders::api::OrdersApi`], which owns the plugin's methods.

use app_core::plugin::AbstractPlugin;
use parity_vectors::{check, graphene_require_throw, require_eq};
use plugin_grouped_orders::api::OrdersApi;
use plugin_grouped_orders::plugin::GroupedOrdersPlugin;
use protocol::asset::asset::Price;

use crate::helpers::{create_bitasset_cpp_defaults, create_bitasset_default, AppFixture};

/// `grouped_orders_api_tests/api_limit_get_grouped_limit_orders`: the grouped
/// book API enforces its configured limit (250) and returns an empty book.
#[test]
fn api_limit_get_grouped_limit_orders() {
    let mut app_fixture = AppFixture::for_test(
        "api_limit_get_grouped_limit_orders",
        "grouped_orders_api_tests",
    );
    let fixture = &mut app_fixture.fixture;

    // account_id_type() does 3 ops
    create_bitasset_default(fixture, "USD", protocol::types::ids::AccountId::default());
    fixture
        .create_account("dan", parity_vectors::keys::generate_public_key("dan"))
        .unwrap();
    fixture
        .create_account("bob", parity_vectors::keys::generate_public_key("bob"))
        .unwrap();
    let bit_jmj_id = create_bitasset_cpp_defaults(fixture, "JMJBIT");
    fixture.generate_block();

    let start: Option<Price> = None;
    let core = protocol::types::ids::AssetId::default().to_string();
    let bit_jmj = bit_jmj_id.to_string();

    app_fixture.with_app(|app| {
        app.register_plugin(Box::new(GroupedOrdersPlugin::new(app)), false)
            .unwrap();
        app.enable_plugin("grouped_orders").unwrap();
        app.with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
            plugin.plugin_initialize(&app_core::config_util::OptionsMap::new())
        })
        .unwrap()
        .unwrap();
        app.with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
            plugin.plugin_startup()
        })
        .unwrap()
        .unwrap();
        let orders_api = OrdersApi::new(app);

        graphene_require_throw!(orders_api.get_grouped_limit_orders(&core, &core, 10, start, 260));
        let orders = orders_api
            .get_grouped_limit_orders(&core, &bit_jmj, 10, start, 240)
            .unwrap();
        require_eq!(orders.len(), 0usize);
        check!(orders.is_empty());
    });
}
