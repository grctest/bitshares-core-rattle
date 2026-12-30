//! Port of `tests/elasticsearch/main.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( elasticsearch_tests,
//! database_fixture )` with three cases. Each one talks to a real
//! Elasticsearch server at `GRAPHENE_TESTING_ES_URL`, starts the witness node
//! with the `elasticsearch` (account history) and `es_objects` plugins, and
//! waits for documents to be indexed. None of that is available here:
//!
//! - the application has no plugin startup or websocket API in the ported
//!   `app-core` (the concrete plugins exist as crates, but nothing runs them
//!   inside a node),
//! - the tests' `app.elasticsearch_thread` and `app.get_plugin<..>()` calls
//!   have no counterpart,
//! - the `graphene::utilities::ES` helper with `endpoint`/`query` fields and
//!   the free `deleteAll`/`simpleQuery`/`getEndPoint` functions are not
//!   ported; [`EsClient`] is the ported client,
//! - there is no Elasticsearch server in this environment.
//!
//! The three live-server cases are `#[ignore]`d with an explicit reason; set
//! `GRAPHENE_TESTING_ES_URL` and run with `--ignored` to execute them.
//! `elasticsearch_history_api` also has a mock-server test that runs without
//! a live Elasticsearch.

use fc_base::time::TimePointSec;

/// `elasticsearch_tests/elasticsearch_account_history`: index applied block
/// operations into a live Elasticsearch server and query the documents.
#[test]
#[ignore = "requires a live Elasticsearch at GRAPHENE_TESTING_ES_URL"]
fn elasticsearch_account_history() {
    use crate::helpers::{delete_all, get_end_point, simple_query, Es};
    use parity_vectors::options::testing_es_url;
    use plugin_elasticsearch::elasticsearch_plugin::generate_index_name;

    if std::env::var("GRAPHENE_TESTING_ES_URL").is_err() {
        return;
    }
    let prefix = "bitshares-account-history-test-";
    let mut es = Es::new(prefix, "");
    assert!(delete_all(&es));
    assert_eq!(es.client.base_url(), testing_es_url());
    assert_eq!(
        generate_index_name(TimePointSec::new(1_589_673_600), "bitshares-").unwrap(),
        "bitshares-2020-05"
    );
    assert!(crate::helpers::check_es(&es));
    assert!(es.client.check_version_7_or_above());

    crate::helpers::index_applied_block_with_plugin(prefix, &es.client);
    es.client.get(&format!("{prefix}*/_refresh"));
    es.endpoint = format!("{prefix}*/_count");
    es.query = r#"{"query":{"match_all":{}}}"#.to_string();
    let count = simple_query(&es);
    assert!(count.contains(r#""count":4"#), "{count}");
    es.endpoint = format!("{prefix}*/_search");
    es.query = r#"{"query":{"match_all":{}}}"#.to_string();
    let search = simple_query(&es);
    assert!(search.contains("2.9.0"), "{search}");
    let doc = get_end_point(&es);
    assert!(doc.contains("hits"), "{doc}");
    assert!(delete_all(&es));
}

/// `elasticsearch_tests/elasticsearch_objects`: index chain objects into the
/// live Elasticsearch server through the `es_objects` plugin.
#[test]
#[ignore = "requires a live Elasticsearch at GRAPHENE_TESTING_ES_URL"]
fn elasticsearch_objects() {
    use crate::helpers::{delete_all, Es};
    use app_core::config_util::OptionsMap;
    use parity_vectors::database_fixture::DatabaseFixture;
    use plugin_es_objects::es_objects_plugin::EsObjectsPluginImpl;
    use plugin_es_objects::plugin_options::ObjectOptions;
    use protocol::asset::asset::{Asset, Price};
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId};
    use util_misc::program_options::{OptionSpec, OptionsDescription};

    if std::env::var("GRAPHENE_TESTING_ES_URL").is_err() {
        return;
    }
    let prefix = "bitshares-es-objects-test-";
    let es = Es::new(prefix, "");
    assert!(delete_all(&es));
    let asset_index = ObjectOptions::new(true, false, false, "asset");
    assert_eq!(asset_index.index_name, "asset");
    assert!(asset_index.enabled);

    let mut fixture = DatabaseFixture::for_test("es_objects_live", "es_tests");
    let alice_key = parity_vectors::keys::generate_private_key("alice");
    let alice = fixture
        .create_account("alice", parity_vectors::keys::public_key_of(&alice_key))
        .unwrap();
    fixture
        .transfer(AccountId::default(), alice, Asset::new(300, AssetId::default()))
        .unwrap();
    let usd = fixture
        .create_user_issued_asset_with(
            "USD",
            alice,
            0,
            Price::new(Asset::new(1, AssetId::new(1).unwrap()), Asset::new(1, AssetId::default())),
            2,
            0,
            Default::default(),
        )
        .unwrap();
    fixture
        .push_operation(Operation::LimitOrderCreate(
            protocol::asset::market::LimitOrderCreateOperation {
                seller: alice,
                amount_to_sell: Asset::new(100, AssetId::default()),
                min_to_receive: Asset::new(100, usd),
                expiration: fc_base::time::TimePointSec::new(u32::MAX),
                ..Default::default()
            },
        ))
        .unwrap();
    fixture.generate_block();

    let description = OptionsDescription::new("es_objects")
        .add_options([
            OptionSpec::value("es-objects-elasticsearch-url"),
            OptionSpec::value("es-objects-index-prefix"),
        ]);
    let args = vec![
        format!("--es-objects-elasticsearch-url={}", es.client.base_url()),
        format!("--es-objects-index-prefix={prefix}"),
    ];
    let parsed = util_misc::program_options::parse_command_line(&args, &description).unwrap();
    let options = OptionsMap::with_command_line(parsed);

    let mut plugin = EsObjectsPluginImpl::new();
    plugin.init_program_options(&options).unwrap();
    plugin.sync_db(&fixture.db, true).unwrap();
    es.client.get(&format!("{prefix}*/_refresh"));
    for index in ["asset", "bitasset", "limitorder", "budget", "account", "balance"] {
        let response = es.client.get(&format!("{prefix}{index}/_count"));
        assert!(!response.contains("index_not_found_exception"), "{index}: {response}");
    }
    assert!(delete_all(&es));
}


/// `elasticsearch_history_api` against a mock Elasticsearch HTTP server.
///
/// The live-server case is ignored above; this exercises the same pagination
/// contract (`get_account_history` with `stop`, `limit` and `start`) over the
/// plugin's query/serialization path without requiring Elasticsearch.
#[test]
fn elasticsearch_history_api() {
    use std::io::Write;
    use std::thread;

    use fc_base::variant::Variant;
    use platform_net::http::Connection;
    use platform_net::ip::Endpoint;
    use platform_net::tcp_socket::TcpServer;
    use plugin_elasticsearch::elasticsearch_plugin::ElasticsearchPluginImpl;
    use protocol::types::ids::{AccountId, OperationHistoryId};
    use util_elasticsearch_client::elasticsearch::EsClient;

    // Accounting for the C++ fixture: account 1.2.0 (A) owns operations
    // 0,1,3,5 and account 1.2.1 (B, dan) is affected by the account
    // creation in op 1 and owns 1,2,4,6. Operation ids are
    // operation_history instances.
    const ACCOUNT_A: &str = "1.2.0";
    const ACCOUNT_B: &str = "1.2.1";
    let fake_ops: Vec<(u32, &str)> = vec![
        (0, ACCOUNT_A),
        (1, ACCOUNT_A),
        (1, ACCOUNT_B),
        (2, ACCOUNT_B),
        (3, ACCOUNT_A),
        (4, ACCOUNT_B),
        (5, ACCOUNT_A),
        (6, ACCOUNT_B),
    ];

    fn source_json(account: &str, instance: u32) -> String {
        let op = r#"[0,{"fee":{"amount":1,"asset_id":"1.3.0"},"from":"1.2.0","to":"1.2.1","amount":{"amount":5,"asset_id":"1.3.0"},"extensions":[]}]"#;
        let result = r#"[0,{}]"#;
        let quote = |text: &str| {
            fc_io::json::to_string(&Variant::String(text.to_string())).unwrap()
        };
        let op_id = format!("1.11.{instance}");
        format!(
            r#"{{"account_history":{{"id":"2.9.{instance}","account":"{account}","operation_id":"{op_id}","sequence":{},"next":"2.9.0"}},"operation_history":{{"trx_in_block":0,"op_in_trx":0,"virtual_op":0,"is_virtual":false,"fee_payer":"1.2.0","op":{},"operation_result":{},"op_object":null,"operation_result_object":null}},"block_data":{{"block_num":10,"block_time":"2020-05-17T00:00:00","trx_id":"abc"}}}}"#,
            instance + 1,
            quote(op),
            quote(result)
        )
    }

    fn extract_after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
        text.find(prefix).map(|index| &text[index + prefix.len()..])
    }

    // Expected hits for a query body.
    fn answer(query: &str, fake_ops: &[(u32, &str)]) -> String {
        let account = extract_after(query, "account_history.account: ")
            .and_then(|rest| rest.split(|c: char| c == ' ' || c == '"' || c == '\n').next())
            .unwrap_or("");
        let range = extract_after(query, "operation_id_num: ")
            .and_then(|rest| rest.split('"').next())
            .unwrap_or("[0 TO 0]");
        let size_pos = extract_after(query, "\"size\": ").and_then(|rest| {
            rest.split(|c: char| !c.is_ascii_digit()).next()
        });
        let size: usize = size_pos.and_then(|text| text.parse().ok()).unwrap_or(4);
        let (stop, start, inclusive_stop) = if let Some(body) = range.strip_prefix('[') {
            let body = body.trim_end_matches(']');
            let (low, high) = body.split_once(" TO ").unwrap_or(("0", "0"));
            (low.trim().parse::<u32>().unwrap_or(0), high.trim().parse::<u32>().unwrap_or(0), true)
        } else if let Some(body) = range.strip_prefix('{') {
            let body = body.trim_end_matches(']');
            let (low, high) = body.split_once(" TO ").unwrap_or(("0", "0"));
            (low.trim().parse::<u32>().unwrap_or(0), high.trim().parse::<u32>().unwrap_or(0), false)
        } else {
            (0, 0, true)
        };
        let mut selected: Vec<u32> = fake_ops
            .iter()
            .filter(|(instance, owner)| {
                *owner == account
                    && if inclusive_stop {
                        *instance >= stop && *instance <= start
                    } else {
                        *instance > stop && *instance <= start
                    }
            })
            .map(|(instance, _)| *instance)
            .collect();
        selected.sort();
        selected.reverse();
        selected.truncate(size);
        let hits: Vec<String> = selected
            .iter()
            .map(|instance| format!(r#"{{"_source":{}}}"#, source_json(account, *instance)))
            .collect();
        format!(
            r#"{{"hits":{{"total":{{"value":{},"relation":"eq"}},"hits":[{}]}}}}"#,
            selected.len(),
            hits.join(",")
        )
    }

    // Each call does GET /_nodes then POST */_search.
    let calls: Vec<(AccountId, OperationHistoryId, u64, OperationHistoryId, Vec<u32>)> = vec![
        (AccountId::new(0).unwrap(), OperationHistoryId::default(), 4, OperationHistoryId::new(9).unwrap(), vec![5, 3, 1, 0]),
        (AccountId::new(0).unwrap(), OperationHistoryId::default(), 4, OperationHistoryId::new(6).unwrap(), vec![5, 3, 1, 0]),
        (AccountId::new(0).unwrap(), OperationHistoryId::default(), 4, OperationHistoryId::new(4).unwrap(), vec![3, 1, 0]),
        (AccountId::new(0).unwrap(), OperationHistoryId::default(), 4, OperationHistoryId::new(2).unwrap(), vec![1, 0]),
        (AccountId::new(0).unwrap(), OperationHistoryId::new(1).unwrap(), 5, OperationHistoryId::new(9).unwrap(), vec![5, 3]),
        (AccountId::new(0).unwrap(), OperationHistoryId::new(1).unwrap(), 5, OperationHistoryId::new(4).unwrap(), vec![3]),
        (AccountId::new(0).unwrap(), OperationHistoryId::new(1).unwrap(), 5, OperationHistoryId::new(2).unwrap(), vec![]),
        (AccountId::new(1).unwrap(), OperationHistoryId::default(), 4, OperationHistoryId::new(9).unwrap(), vec![6, 4, 2, 1]),
    ];

    let mut server = TcpServer::new();
    server.listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap()).unwrap();
    let port = server.get_port().unwrap();
    let expect = calls.len() * 2;
    let handle = thread::spawn(move || {
        for _ in 0..expect {
            let mut connection = Connection::new();
            server.accept(connection.get_socket()).unwrap();
            let request = connection.read_request().unwrap();
            let body = if request.path.contains("_nodes") {
                "{}".to_string()
            } else {
                answer(&String::from_utf8_lossy(&request.body), &fake_ops)
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            connection.get_socket().write_all(reply.as_bytes()).unwrap();
            connection.get_socket().flush().unwrap();
        }
    });

    let mut plugin = ElasticsearchPluginImpl::new();
    plugin.options.index_prefix = "bitshares-".to_string();
    plugin.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
    for (account, stop, limit, start, expected) in calls {
        let histories = plugin.get_account_history(account, stop, limit, start).unwrap();
        let got: Vec<u32> = histories
            .iter()
            .map(|entry| entry.base.id.instance() as u32)
            .collect();
        assert_eq!(got, expected, "account {account} stop {stop} limit {limit} start {start}");
    }
    handle.join().unwrap();
}
