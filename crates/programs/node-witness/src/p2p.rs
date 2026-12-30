//! `application_impl::reset_p2p_node` from `libraries/app/application.cpp`.
//!
//! The C++ creates the `graphene::net::node`, loads its configuration from
//! `data_dir/p2p`, installs the application as the node delegate, adds the
//! seed nodes (from `--seed-node`, `--seed-nodes`, or the embedded
//! `seed-nodes.txt`), applies the P2P options, listens, connects and starts
//! syncing from the head block.
//!
//! ## Boundaries
//!
//! - **Multi-valued options.** Boost's `composing()` options can repeat on the
//!   command line; the ported parser stores one value per option. As the
//!   other ports do for `witness-id`, a single value may be a plain string or
//!   a JSON array (`["a:1","b:2"]`), see [`composing_strings`].
//! - The seed node list is `libraries/egenesis/seed-nodes.txt`, which the C++
//!   `#include`s; [`SEED_NODES`] is the same list.

use app_core::application::Application;
use app_core::config_util::OptionsMap;
use fc_base::variant::Variant;
use fc_io::json;
use net_node::node::Node;
use platform_net::ip::Endpoint;

use crate::error::NodeWitnessError;

/// The user agent string of `reset_p2p_node`.
pub const USER_AGENT: &str = app_core::application::P2P_USER_AGENT;

/// The sub-directory of the data directory that holds the node configuration
/// and the peer database.
pub const P2P_DIRECTORY: &str = app_core::application::P2P_DIRECTORY;

/// The embedded seed nodes of `libraries/egenesis/seed-nodes.txt`.
pub const SEED_NODES: [&str; 7] = app_core::application::SEED_NODES;

/// The embedded seed nodes as owned strings.
pub fn seed_nodes() -> Vec<String> {
    SEED_NODES.iter().map(|seed| (*seed).to_string()).collect()
}

/// One `composing()` string option.
///
/// The C++ reads a `std::vector<std::string>`. The ported option map stores
/// one value, so a plain string is one item and a JSON array (or JSON string)
/// is decoded into several, following the `load_value_set` convention of the
/// other ports.
pub fn composing_strings(options: &OptionsMap, name: &str) -> Result<Vec<String>, NodeWitnessError> {
    let Some(text) = options.value(name) else {
        return Ok(Vec::new());
    };
    match json::from_string(text) {
        Ok(Variant::Array(items)) => {
            let mut result = Vec::new();
            for item in &items {
                result.push(item.as_string().map_err(NodeWitnessError::Variant)?);
            }
            Ok(result)
        }
        Ok(Variant::String(item)) => Ok(vec![item]),
        // A plain endpoint such as `1.2.3.4:5` is not JSON at all.
        _ => Ok(vec![text.to_string()]),
    }
}

/// One endpoint-valued option.
pub fn endpoint_option(
    options: &OptionsMap,
    name: &str,
) -> Result<Option<Endpoint>, NodeWitnessError> {
    match options.value(name) {
        Some(text) => Ok(Some(Endpoint::from_string(text)?)),
        None => Ok(None),
    }
}

/// `reset_p2p_node(data_dir)`: create, configure and start the P2P node.
///
/// The full C++ sequence (including installing [`AppNodeDelegate`] as the
/// node delegate, loading `data_dir/p2p`, seed nodes, advertise options,
/// listen/connect and `sync_from`) lives in
/// [`app_core::application::Application::setup_p2p_node`], so the application
/// and the program share one implementation and never create two nodes.
pub fn reset_p2p_node(app: &Application, options: &OptionsMap) -> Result<Node, NodeWitnessError> {
    match app.setup_p2p_node(options)? {
        Some(node) => Ok(node),
        None => Err(NodeWitnessError::Application(
            app_core::application::ApplicationError::assert("P2P network is disabled"),
        )),
    }
}

/// `ilog("Configured p2p node to listen on ${ip}", ...)`.
fn ilog_listening(endpoint: &str) {
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "Configured p2p node to listen on ${ip}",
        ("ip", endpoint.to_string())
    );
}

/// `ilog("Configured p2p node to not listen for incoming connections")`.
fn ilog_not_listening() {
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "Configured p2p node to not listen for incoming connections"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    use app_core::config_util::load_configuration_options;
    use util_misc::program_options::{parse_command_line, OptionsDescription};

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "node-witness-p2p-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn options_from(args: &[&str]) -> OptionsMap {
        let description = OptionsDescription::new("test")
            .add_option(util_misc::program_options::OptionSpec::value("seed-node"))
            .add_option(util_misc::program_options::OptionSpec::value("seed-nodes"))
            .add_option(util_misc::program_options::OptionSpec::value("p2p-endpoint"))
            .add_option(util_misc::program_options::OptionSpec::value("p2p-inbound-endpoint"))
            .add_option(
                util_misc::program_options::OptionSpec::value("p2p-accept-incoming-connections")
                    .implicit_value("true"),
            )
            .add_option(
                util_misc::program_options::OptionSpec::value("p2p-connect-to-new-peers")
                    .implicit_value("true"),
            )
            .add_option(
                util_misc::program_options::OptionSpec::value("p2p-advertise-peer-algorithm")
                    .implicit_value("all"),
            )
            .add_option(
                util_misc::program_options::OptionSpec::value("p2p-advertise-peer-endpoint"),
            )
            .add_option(util_misc::program_options::OptionSpec::value("p2p-exclude-peer-endpoint"));
        let argv: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        OptionsMap::with_command_line(parse_command_line(&argv, &description).unwrap())
    }

    #[test]
    fn the_embedded_seed_list_is_the_cpp_one() {
        assert_eq!(seed_nodes().len(), SEED_NODES.len());
        assert_eq!(seed_nodes()[0], "bts-seed1.abit-more.com:62015");
    }

    #[test]
    fn composing_values_accept_one_string_or_a_json_array() {
        let options = options_from(&["witness_node", "--seed-node", "1.2.3.4:5"]);
        assert_eq!(
            composing_strings(&options, "seed-node").unwrap(),
            vec!["1.2.3.4:5".to_string()]
        );

        let options = options_from(&["witness_node", "--seed-node", r#"["a:1","b:2"]"#]);
        assert_eq!(
            composing_strings(&options, "seed-node").unwrap(),
            vec!["a:1".to_string(), "b:2".to_string()]
        );

        let options = options_from(&["witness_node"]);
        assert!(composing_strings(&options, "seed-node").unwrap().is_empty());
    }

    #[test]
    fn endpoint_options_parse() {
        let options = options_from(&["witness_node", "--p2p-endpoint", "127.0.0.1:0"]);
        assert_eq!(
            endpoint_option(&options, "p2p-endpoint").unwrap(),
            Some(Endpoint::from_string("127.0.0.1:0").unwrap())
        );
        assert_eq!(endpoint_option(&options, "p2p-inbound-endpoint").unwrap(), None);

        let options = options_from(&["witness_node", "--p2p-endpoint", "nope"]);
        assert!(matches!(
            endpoint_option(&options, "p2p-endpoint"),
            Err(NodeWitnessError::Endpoint(_))
        ));
    }

    fn load_genesis(database: &mut chain_core::database::Database) -> Result<(), chain_core::database::ChainError> {
        use chain_core::asset::{AssetDynamicDataObject, AssetObject};
        use chain_core::global::{
            ChainPropertyObject, DynamicGlobalPropertyObject, GlobalPropertyObject,
        };
        use chain_core::governance::WitnessScheduleObject;
        database.create::<GlobalPropertyObject, _>(|_| {})?;
        database.create::<DynamicGlobalPropertyObject, _>(|_| {})?;
        database.create::<AssetObject, _>(|_| {})?;
        database.create::<AssetDynamicDataObject, _>(|_| {})?;
        database.create::<ChainPropertyObject, _>(|_| {})?;
        database.create::<WitnessScheduleObject, _>(|_| {})?;
        Ok(())
    }

    #[test]
    fn reset_creates_the_p2p_directory_and_listens() {
        let dir = temp_dir("reset");
        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut parsed = OptionsMap::new();
        load_configuration_options(&dir, &cfg, &mut parsed).unwrap();
        app.initialize(&dir, parsed).unwrap();

        // Open a chain database so that sync_from has a head block id.
        app.with_chain_database_mut(|database| {
            database
                .open(
                    &dir.join("blockchain"),
                    load_genesis,
                    app_core::application::CURRENT_DB_VERSION,
                )
                .unwrap();
        })
        .unwrap();

        let options = options_from(&[
            "witness_node",
            "--p2p-endpoint",
            "127.0.0.1:0",
            "--seed-nodes",
            "[]",
            "--p2p-inbound-endpoint",
            "127.0.0.1:2",
            "--p2p-advertise-peer-algorithm",
            "list",
            "--p2p-advertise-peer-endpoint",
            "127.0.0.1:1",
            "--p2p-connect-to-new-peers=false",
        ]);
        let node = reset_p2p_node(&app, &options).unwrap();
        assert!(dir.join(P2P_DIRECTORY).is_dir());
        assert_eq!(node.get_connection_count(), 0);
        assert!(app.p2p_node().is_some());
        {
            let node_impl = node.my();
            let borrowed = node_impl.borrow();
            assert_eq!(
                borrowed.node_configuration.inbound_endpoint,
                Some(Endpoint::from_string("127.0.0.1:2").unwrap())
            );
            assert!(!borrowed.node_configuration.connect_to_new_peers);
            // `--seed-nodes=[]` replaced the embedded list.
            assert!(borrowed.seed_nodes.is_empty());
        }
        node.close();
        app.with_chain_database_mut(|database| database.close(false).unwrap())
            .unwrap();
    }
}
