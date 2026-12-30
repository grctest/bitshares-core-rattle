//! Port of `tests/common/elasticsearch.{hpp,cpp}`: the `graphene::utilities::ES`
//! test helper backed by the ported [`EsClient`].

use fc_base::variant::Variant;
use parity_vectors::options::testing_es_url;
use util_elasticsearch_client::elasticsearch::EsClient;

/// `graphene::utilities::ES`.
#[derive(Clone, Debug)]
pub struct Es {
    /// The client carrying the base URL and credentials.
    pub client: EsClient,
    /// Lines of a bulk request waiting to be sent.
    pub bulk_lines: Vec<String>,
    /// Base URL including the trailing slash, e.g. `http://127.0.0.1:9200/`.
    pub elasticsearch_url: String,
    /// Index prefix the test deletes between cases.
    pub index_prefix: String,
    /// Basic auth string.
    pub auth: String,
    /// Relative endpoint for `simpleQuery` / `getEndPoint`.
    pub endpoint: String,
    /// JSON body for `simpleQuery`.
    pub query: String,
}

impl Es {
    /// Build an `ES` for the configured `GRAPHENE_TESTING_ES_URL`.
    pub fn new(index_prefix: &str, auth: &str) -> Self {
        let base = testing_es_url();
        let url = if base.ends_with('/') {
            base.clone()
        } else {
            format!("{base}/")
        };
        Es {
            client: EsClient::new(&url, auth),
            bulk_lines: Vec::new(),
            elasticsearch_url: url,
            index_prefix: index_prefix.to_string(),
            auth: auth.to_string(),
            endpoint: String::new(),
            query: String::new(),
        }
    }
}

/// `checkES(ES&)`: the node answers `_nodes`.
pub fn check_es(es: &Es) -> bool {
    es.client.check_status()
}

/// `getESVersion(ES&)`: the `version.number` string.
pub fn get_es_version(es: &Es) -> Result<String, util_elasticsearch_client::elasticsearch::Error> {
    es.client.get_version()
}

/// `simpleQuery(ES&)`: POST `es.query` to `elasticsearch_url + endpoint`.
pub fn simple_query(es: &Es) -> String {
    es.client.query(&es.endpoint, &es.query)
}

/// `deleteAll(ES&)`: delete `<url><index_prefix>*` and check for an error field.
pub fn delete_all(es: &Es) -> bool {
    let response = es.client.del_response(&format!("{}*", es.index_prefix));
    if response.is_empty() {
        return false;
    }
    match fc_io::json::from_string(&response) {
        Ok(Variant::Object(obj)) => !obj.contains("error"),
        Ok(_) => true,
        Err(_) => false,
    }
}

/// `getEndPoint(ES&)`: GET `elasticsearch_url + endpoint`.
pub fn get_end_point(es: &Es) -> String {
    es.client.get(&es.endpoint)
}

/// Port of the `deleteAll` / `simpleQuery` / `getEndPoint` helpers exercised
/// against a live Elasticsearch server when `GRAPHENE_TESTING_ES_URL` is set.
#[test]
#[ignore = "requires a live Elasticsearch at GRAPHENE_TESTING_ES_URL"]
fn es_helper_round_trips_against_live_server() {
    if std::env::var("GRAPHENE_TESTING_ES_URL").is_err() {
        eprintln!("SKIP: set GRAPHENE_TESTING_ES_URL to run live Elasticsearch tests");
        return;
    }
    let mut es = Es::new("bitshares-es-helper-test-", "");
    assert!(check_es(&es));
    let version = get_es_version(&es).unwrap();
    assert!(version.starts_with("8.") || version.starts_with("7."));
    assert!(es.client.check_version_7_or_above());
    assert!(delete_all(&es));

    let index = "bitshares-es-helper-test-doc";
    for id in ["1", "2"] {
        let mut header = fc_base::variant_object::MutableVariantObject::new();
        header.set("_index", Variant::string(index));
        header.set("_id", Variant::string(id));
        let lines = util_elasticsearch_client::elasticsearch::create_bulk(
            &header,
            r#"{"kind":"unit-test"}"#.to_string(),
        )
        .unwrap();
        assert!(es.client.send_bulk(&lines).unwrap(), "bulk failed: {lines:?}");
    }
    es.client.get(&format!("{index}/_refresh"));

    es.endpoint = format!("{index}/_count");
    es.query = r#"{"query":{"match_all":{}}}"#.to_string();
    let response = simple_query(&es);
    assert!(response.contains(r#""count":2"#), "{response}");
    es.query.clear();
    let response = get_end_point(&es);
    assert!(response.contains(r#""count":2"#), "{response}");
    assert!(delete_all(&es));
}

/// Apply a transfer block on a fresh fixture and index its operations through
/// the ported Elasticsearch plugin into the live server.
pub fn index_applied_block_with_plugin(
    prefix: &str,
    client: &EsClient,
) -> plugin_elasticsearch::elasticsearch_plugin::ElasticsearchPluginImpl {
    use app_core::config_util::OptionsMap;
    use parity_vectors::database_fixture::DatabaseFixture;
    use plugin_elasticsearch::elasticsearch_plugin::ElasticsearchPluginImpl;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::{AccountId, AssetId};
    use util_misc::program_options::{OptionSpec, OptionsDescription};

    let url = testing_es_url();
    let mut fixture = DatabaseFixture::for_test("es_plugin_live", "es_tests");
    let alice_key = parity_vectors::keys::generate_private_key("alice");
    let alice = fixture
        .create_account("alice", parity_vectors::keys::public_key_of(&alice_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), alice, Asset::new(1234, AssetId::default()))
        .unwrap();
    let block = fixture.generate_block();

    let description = OptionsDescription::new("elasticsearch")
        .add_options([
            OptionSpec::value("elasticsearch-node-url"),
            OptionSpec::value("elasticsearch-index-prefix"),
            OptionSpec::value("elasticsearch-bulk-sync"),
            OptionSpec::value("elasticsearch-operation-string"),
        ]);
    let args = vec![
        format!("--elasticsearch-node-url={url}"),
        format!("--elasticsearch-index-prefix={prefix}"),
        "--elasticsearch-bulk-sync=100".to_string(),
        "--elasticsearch-operation-string=true".to_string(),
    ];
    let parsed = util_misc::program_options::parse_command_line(&args, &description).unwrap();
    let options = OptionsMap::with_command_line(parsed);

    use chain_core::history::{AccountHistoryIndex, OperationHistoryIndex};
    fixture.db.add_index::<OperationHistoryIndex>().unwrap();
    fixture.db.add_index::<AccountHistoryIndex>().unwrap();
    fixture.db.restore_applied_operations();
    let mut plugin = ElasticsearchPluginImpl::new();
    plugin.init_program_options(&options).unwrap();
    plugin
        .update_account_histories(&mut fixture.db, &block)
        .unwrap();
    plugin.send_bulk(block.header.block_num()).unwrap();
    client.get(&format!("{prefix}*/_refresh"));
    plugin
}

/// Wire the ported Elasticsearch plugin to a real applied block and the live
/// server, verifying that operation-history documents are indexed.
#[test]
#[ignore = "requires a live Elasticsearch at GRAPHENE_TESTING_ES_URL"]
fn es_plugin_indexes_applied_block_into_live_es() {
    if std::env::var("GRAPHENE_TESTING_ES_URL").is_err() {
        eprintln!("SKIP: set GRAPHENE_TESTING_ES_URL to run live Elasticsearch tests");
        return;
    }
    let prefix = "bitshares-es-plugin-test-";
    let es = Es::new(prefix, "");
    assert!(delete_all(&es));
    index_applied_block_with_plugin(prefix, &es.client);
    let response = es.client.get(&format!("{prefix}*/_count"));
    assert!(response.contains(r#""count":4"#), "{response}");
    assert!(delete_all(&es));
}
