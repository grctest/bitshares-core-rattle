//! The grouped-orders API methods.
//!
//! Port of `orders_api::get_tracked_groups` and
//! `orders_api::get_grouped_limit_orders` from `libraries/app/api.cpp`.
//! `app-core` declares the same API surface ([`app_core::api::OrdersApi`]) but
//! owns neither this plugin nor its index, so the C++ bodies live here, next
//! to the data they read; the app's API object can delegate to
//! [`OrdersApi`] once the plugin is registered.
//!
//! `orders_api::get_grouped_limit_orders` walks the grouped book:
//!
//! 1. cap `limit` by the `api-limit-get-grouped-limit-orders` option,
//! 2. clamp the requested start price between the market's maximum and
//!    minimum price,
//! 3. read the group entries between the start price and the minimum price.

use std::collections::BTreeSet;

use app_core::api::LimitOrderGroup;
use app_core::config_util::GRAPHENE_MAX_NESTED_OBJECTS;
use app_core::database_api::ApiError;
use app_core::application::Application;
use app_core::database_api::DatabaseApiHelper;
use chain_core::helpers::ShareType;
use fc_base::variant::{FromVariant, ToVariant, Variant};
use protocol::asset::asset::Price;
use protocol::types::ids::AssetId;

use crate::error::GroupedOrdersError;
use crate::group::LimitOrderGroupKey;
use crate::plugin::GroupedOrdersPlugin;

/// The C++ `orders_api`, restricted to the methods of the grouped-orders
/// plugin.
pub struct OrdersApi {
    app: Application,
}

impl OrdersApi {
    /// `orders_api(application& app)`.
    pub fn new(app: &Application) -> Self {
        OrdersApi { app: app.clone() }
    }

    /// The application.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// `get_tracked_groups()`: the groups the plugin tracks.
    pub fn get_tracked_groups(&self) -> Result<BTreeSet<u16>, GroupedOrdersError> {
        self.app
            .with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
                plugin.tracked_groups().clone()
            })
            .map_err(|_| GroupedOrdersError::PluginNotEnabled)
    }

    /// `get_grouped_limit_orders(base_asset, quote_asset, group, start,
    /// limit)`.
    pub fn get_grouped_limit_orders(
        &self,
        base_asset: &str,
        quote_asset: &str,
        group: u16,
        start: Option<Price>,
        limit: u32,
    ) -> Result<Vec<LimitOrderGroup>, GroupedOrdersError> {
        let options = self.app.get_options();
        let configured_limit = options.api_limit_get_grouped_limit_orders;
        if limit > configured_limit {
            return Err(GroupedOrdersError::ApiLimitExceeded { configured_limit });
        }

        let limit_groups = self
            .app
            .with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
                plugin.limit_order_groups()
            })
            .map_err(|_| GroupedOrdersError::PluginNotEnabled)??;

        let (base_asset_id, quote_asset_id) = self.resolve_assets(base_asset, quote_asset)?;

        let mut max_price = Price::max(base_asset_id, quote_asset_id);
        let min_price = Price::min(base_asset_id, quote_asset_id);
        if let Some(start) = start {
            if !start.is_null() {
                // max_price = std::max( std::min( max_price, start ), min_price ).
                let mut capped = max_price;
                if start < capped {
                    capped = start;
                }
                max_price = if capped < min_price { min_price } else { capped };
            }
        }

        let start_key = LimitOrderGroupKey::new(group, max_price);
        // The C++ uses upper_bound here to avoid expensive price comparisons.
        let end_key = LimitOrderGroupKey::new(group, min_price);
        let mut result = Vec::new();
        for (key, data) in limit_groups.range(start_key..) {
            if *key > end_key || result.len() >= limit as usize {
                break;
            }
            result.push(LimitOrderGroup {
                min_price: key.min_price,
                max_price: data.max_price,
                total_for_sale: data.total_for_sale,
            });
        }
        Ok(result)
    }

    /// `fc::api<orders_api>`: call a method by its JSON-RPC name.
    pub fn call_method(&self, method: &str, args: &[Variant]) -> Result<Variant, GroupedOrdersError> {
        match method {
            "get_tracked_groups" => self
                .get_tracked_groups()?
                .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                .map_err(GroupedOrdersError::Variant),
            "get_grouped_limit_orders" => {
                let string_arg = |index: usize| {
                    String::from_variant(
                        args.get(index).unwrap_or(&Variant::Null),
                        GRAPHENE_MAX_NESTED_OBJECTS,
                    )
                    .map_err(GroupedOrdersError::Variant)
                };
                let base_asset = string_arg(0)?;
                let quote_asset = string_arg(1)?;
                let group = u16::from_variant(
                    args.get(2).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(GroupedOrdersError::Variant)?;
                let start = match args.get(3) {
                    None | Some(Variant::Null) => None,
                    Some(value) => Some(
                        Price::from_variant(value, GRAPHENE_MAX_NESTED_OBJECTS)
                            .map_err(GroupedOrdersError::Variant)?,
                    ),
                };
                let limit = u32::from_variant(
                    args.get(4).unwrap_or(&Variant::Null),
                    GRAPHENE_MAX_NESTED_OBJECTS,
                )
                .map_err(GroupedOrdersError::Variant)?;
                self.get_grouped_limit_orders(&base_asset, &quote_asset, group, start, limit)?
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(GroupedOrdersError::Variant)
            }
            other => Err(GroupedOrdersError::MethodNotFound(other.to_string())),
        }
    }

    /// `database_api_helper::get_asset_from_string(..)->get_id()` for both.
    fn resolve_assets(
        &self,
        base_asset: &str,
        quote_asset: &str,
    ) -> Result<(AssetId, AssetId), GroupedOrdersError> {
        let options = self.app.get_options();
        let result = self.app.with_chain_database(|db| {
            let helper = DatabaseApiHelper::new(db, Some(&options));
            let base: AssetId = helper.get_asset_id_from_string(base_asset)?;
            let quote: AssetId = helper.get_asset_id_from_string(quote_asset)?;
            Ok::<(AssetId, AssetId), ApiError>((base, quote))
        });
        match result {
            Some(inner) => inner.map_err(GroupedOrdersError::from),
            None => Err(GroupedOrdersError::PluginNotStarted),
        }
    }

    /// The `total_for_sale` of one group entry, as a helper for tests and the
    /// future order-book API.
    pub fn total_for_sale(
        &self,
        group: u16,
        min_price: Price,
    ) -> Result<Option<ShareType>, GroupedOrdersError> {
        let limit_groups = self
            .app
            .with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
                plugin.limit_order_groups()
            })
            .map_err(|_| GroupedOrdersError::PluginNotEnabled)??;
        Ok(limit_groups
            .get(&LimitOrderGroupKey::new(group, min_price))
            .map(|data| data.total_for_sale))
    }
}

impl app_core::api::OrdersApiSource for OrdersApi {
    fn get_tracked_groups(&self) -> Result<protocol::auth::compat::FlatSet<u16>, ApiError> {
        OrdersApi::get_tracked_groups(self)
            .map(|groups| groups.into_iter().collect())
            .map_err(|error| ApiError::assert(error.to_string()))
    }

    fn get_grouped_limit_orders(
        &self,
        base_asset: &str,
        quote_asset: &str,
        group: u16,
        start: Option<Price>,
        limit: u32,
    ) -> Result<Vec<LimitOrderGroup>, ApiError> {
        OrdersApi::get_grouped_limit_orders(self, base_asset, quote_asset, group, start, limit)
            .map_err(|error| ApiError::assert(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_core::application::Application;
    use app_core::plugin::AbstractPlugin;
    use chain_core::database::Database;
    use chain_core::market::LimitOrderObject;
    use protocol::asset::asset::Asset;

    fn asset(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn price(base: i64, quote: i64, base_asset: u64, quote_asset: u64) -> Price {
        Price::new(
            Asset::new(base, asset(base_asset)),
            Asset::new(quote, asset(quote_asset)),
        )
    }

    /// Create two assets with symbols, returning their ids.
    fn create_assets(app: &Application) -> (AssetId, AssetId) {
        app.with_chain_database_mut(|db: &mut Database| {
            let mut ids = Vec::new();
            for symbol in ["AAA", "BBB"] {
                let id = db
                    .create::<chain_core::asset::AssetObject, _>(
                        |asset_object: &mut chain_core::asset::AssetObject| {
                            asset_object.symbol = symbol.to_string();
                        },
                    )
                    .unwrap();
                ids.push(AssetId::from_object_id(id).unwrap());
            }
            (ids[0], ids[1])
        })
        .unwrap()
    }

    fn add_order(app: &Application, for_sale: i64, sell_price: Price) {
        app.with_chain_database_mut(|db| {
            db.create::<LimitOrderObject, _>(|order: &mut LimitOrderObject| {
                order.for_sale = for_sale;
                order.sell_price = sell_price;
            })
            .unwrap();
        })
        .unwrap();
    }

    /// Register, enable, initialize and start the plugin, as the application
    /// does.
    fn start_plugin(app: &Application) {
        app.register_plugin(Box::new(GroupedOrdersPlugin::new(app)), true)
            .unwrap();
        app.with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
            plugin
                .plugin_initialize(&app_core::config_util::OptionsMap::new())
                .unwrap();
            plugin.plugin_startup().unwrap();
        })
        .unwrap();
    }

    fn app_with_plugin() -> Application {
        let app = Application::new();
        start_plugin(&app);
        app
    }

    #[test]
    fn tracked_groups_needs_the_plugin() {
        let app = Application::new();
        let api = OrdersApi::new(&app);
        assert!(matches!(
            api.get_tracked_groups(),
            Err(GroupedOrdersError::PluginNotEnabled)
        ));
    }

    #[test]
    fn tracked_groups_reads_the_plugin() {
        let app = app_with_plugin();
        let api = OrdersApi::new(&app);
        assert_eq!(api.get_tracked_groups().unwrap(), BTreeSet::from([10, 100]));
        let app_api = app_core::api::OrdersApi::new(&app);
        let groups: BTreeSet<u16> = app_api.get_tracked_groups().unwrap().iter().copied().collect();
        assert_eq!(groups, BTreeSet::from([10, 100]));
    }

    #[test]
    fn the_api_limit_is_checked() {
        let app = app_with_plugin();
        let api = OrdersApi::new(&app);
        let configured = app.get_options().api_limit_get_grouped_limit_orders;
        assert!(matches!(
            api.get_grouped_limit_orders("AAA", "BBB", 10, None, configured + 1),
            Err(GroupedOrdersError::ApiLimitExceeded { .. })
        ));
    }

    #[test]
    fn grouped_limit_orders_are_bounded_by_the_market_prices() {
        let app = Application::new();
        let (aaa, bbb) = create_assets(&app);
        // The book: sell AAA for BBB at 2, 3 and 5 BBB per AAA.
        add_order(&app, 10, price(2, 1, aaa.instance, bbb.instance));
        add_order(&app, 20, price(3, 1, aaa.instance, bbb.instance));
        add_order(&app, 30, price(5, 1, aaa.instance, bbb.instance));
        start_plugin(&app);

        let api = OrdersApi::new(&app);
        // A 100% group keeps each price apart.
        let groups = api.get_grouped_limit_orders("AAA", "BBB", 100, None, 100).unwrap();
        assert!(!groups.is_empty());
        assert_eq!(groups.iter().map(|g| g.total_for_sale).sum::<i64>(), 60);

        // With a start price the walk begins at the first entry whose price
        // is not above it (the book descends), so the 2/1 entry still shows.
        let start = Some(price(3, 1, aaa.instance, bbb.instance));
        let from_start = api
            .get_grouped_limit_orders("AAA", "BBB", 100, start, 100)
            .unwrap();
        assert_eq!(from_start.len(), 2);
        assert_eq!(from_start[0].min_price, start.unwrap());
        assert_eq!(
            from_start.iter().map(|g| g.total_for_sale).sum::<i64>(),
            30
        );
    }

    #[test]
    fn grouped_limit_orders_need_known_assets() {
        let app = app_with_plugin();
        let api = OrdersApi::new(&app);
        assert!(api
            .get_grouped_limit_orders("missing", "BBB", 10, None, 10)
            .is_err());
    }

    #[test]
    fn one_group_merges_nearby_prices() {
        let app = Application::new();
        let (aaa, bbb) = create_assets(&app);
        add_order(&app, 10, price(100, 1, aaa.instance, bbb.instance));
        add_order(&app, 20, price(1001, 10, aaa.instance, bbb.instance));
        start_plugin(&app);
        let api = OrdersApi::new(&app);
        let groups = api.get_grouped_limit_orders("AAA", "BBB", 100, None, 100).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].total_for_sale, 30);
        assert_eq!(groups[0].min_price, price(100, 1, aaa.instance, bbb.instance));
        assert_eq!(groups[0].max_price, price(1001, 10, aaa.instance, bbb.instance));
        assert_eq!(
            api.total_for_sale(100, price(100, 1, aaa.instance, bbb.instance))
                .unwrap(),
            Some(30)
        );
    }
}
