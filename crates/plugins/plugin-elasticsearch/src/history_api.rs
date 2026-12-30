//! Port of the history queries of the Elasticsearch plugin:
//! `get_operation_by_id`, `get_account_history`, `fromEStoOperation` and the
//! query strings they send, from
//! `libraries/plugins/elasticsearch/elasticsearch_plugin.cpp`.
//!
//! The methods extend [`ElasticsearchPluginImpl`] in this module; the fields
//! they read are public for that reason.
//!
//! `fromEStoOperation` keeps a C++ quirk: it assigns `virtual_op` to
//! `trx_in_block`.

use app_core::plugin::PluginError;
use chain_core::history::OperationHistoryObject;
use fc_base::time::TimePointSec as FcTimePointSec;
use fc_base::variant::{FromVariant, Variant};
use fc_io::json;
use protocol::core::base::OperationResult;
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, OperationHistoryId};

use crate::elasticsearch_plugin::{ElasticsearchPluginImpl, MAX_DEPTH};
use crate::plugin_options::Mode;

/// The `_search` path, with the `_doc` type for Elasticsearch 6.
fn search_uri(plugin: &ElasticsearchPluginImpl) -> String {
    format!(
        "{}{}",
        plugin.options.index_prefix,
        if plugin.is_es_version_7_or_above {
            "*/_search"
        } else {
            "*/_doc/_search"
        }
    )
}

/// The query of `get_operation_by_id`.
pub fn operation_by_id_query(operation_id_string: &str) -> String {
    format!(
        r#"
   {{
      "query": {{
         "match":
         {{
            "account_history.operation_id": "{operation_id_string}"
         }}
      }}
   }}
   "#
    )
}

/// The query of `get_account_history`.
///
/// `stop_number == 0` gives an inclusive lower bound, and a larger stop an
/// exclusive one, exactly like the C++ (which notes that this is "either
/// redundant or buggy").
pub fn account_history_query(
    account_id: AccountId,
    stop: OperationHistoryId,
    limit: u64,
    start: OperationHistoryId,
) -> String {
    let account_id_string = account_id.to_string();
    let stop_number = stop.instance;
    let start_number = start.instance;

    let mut range = String::new();
    if stop_number == 0 {
        range = format!(" AND operation_id_num: [{stop_number} TO {start_number}]");
    } else if stop_number > 0 {
        range = format!(" AND operation_id_num: {{{stop_number} TO {start_number}]");
    }

    format!(
        r#"
   {{
      "size": {limit},
      "sort" : [{{ "operation_id_num" : {{"order" : "desc"}}}}],
      "query": {{
         "bool": {{
            "must": [
            {{
               "query_string": {{
                  "query": "account_history.account: {account_id_string}{range}"
               }}
            }}
            ]
         }}
      }}
   }}
   "#
    )
}

/// `fromEStoOperation(source)`: rebuild the history object from one ES hit.
pub fn from_es_to_operation(source: &Variant) -> Result<OperationHistoryObject, PluginError> {
    let mut result = OperationHistoryObject::default();

    let operation_id = source.index_key("account_history")?.index_key("operation_id")?;
    result.base.id = OperationHistoryId::from_variant(operation_id, MAX_DEPTH)?.to_object_id();

    let operation_history = source.index_key("operation_history")?;
    let op = json::from_string(&operation_history.index_key("op")?.as_string()?)?;
    result.op = Operation::from_variant(&op, MAX_DEPTH)?;

    let operation_result =
        json::from_string(&operation_history.index_key("operation_result")?.as_string()?)?;
    result.result = OperationResult::from_variant(&operation_result, MAX_DEPTH)?;

    let block_data = source.index_key("block_data")?;
    result.block_num = block_data.index_key("block_num")?.as_uint64()? as u32;
    result.trx_in_block = operation_history.index_key("trx_in_block")?.as_uint64()? as u16;
    result.op_in_trx = operation_history.index_key("op_in_trx")?.as_uint64()? as u16;
    // The C++ assigns virtual_op to trx_in_block; kept for parity.
    result.trx_in_block = operation_history.index_key("virtual_op")?.as_uint64()? as u16;
    result.is_virtual = operation_history.index_key("is_virtual")?.as_bool()?;

    result.block_time = FcTimePointSec::from_iso_string(
        &block_data.index_key("block_time")?.as_string()?,
    )
    .map(chain_core::helpers::TimePointSec::from)
    .map_err(|error| PluginError::assert(format!("{error}")))?;

    Ok(result)
}

impl ElasticsearchPluginImpl {
    /// `get_operation_by_id(id)`: query one operation history document.
    pub fn get_operation_by_id(
        &self,
        id: OperationHistoryId,
    ) -> Result<OperationHistoryObject, PluginError> {
        let operation_id_string = id.to_object_id().to_string();
        let query = operation_by_id_query(&operation_id_string);
        let response = self.es()?.query(&search_uri(self), &query);
        let variant_response = json::from_string(&response)?;
        let source = variant_response
            .index_key("hits")?
            .index_key("hits")?
            .index_pos(0)?
            .index_key("_source")?;
        from_es_to_operation(source)
    }

    /// `get_account_history(account_id, stop, limit, start)`: query the
    /// account's operations, newest first.
    pub fn get_account_history(
        &self,
        account_id: AccountId,
        stop: OperationHistoryId,
        limit: u64,
        start: OperationHistoryId,
    ) -> Result<Vec<OperationHistoryObject>, PluginError> {
        let query = account_history_query(account_id, stop, limit, start);
        let mut result = Vec::new();

        if !self.es()?.check_status() {
            return Ok(result);
        }

        let response = self.es()?.query(&search_uri(self), &query);
        let variant_response = json::from_string(&response)?;

        let hits = variant_response.index_key("hits")?.index_key("total")?;
        let size: u64 = if hits.is_object() {
            // ES-7.
            hits.index_key("value")?.as_uint64()?
        } else {
            // Probably ES-6.
            hits.as_uint64()?
        };
        let size = std::cmp::min(size, limit) as usize;

        let data = variant_response.index_key("hits")?.index_key("hits")?;
        for index in 0..size {
            let source = data.index_pos(index)?.index_key("_source")?;
            result.push(from_es_to_operation(source)?);
        }
        Ok(result)
    }

    /// `get_running_mode()`.
    pub fn get_running_mode(&self) -> Mode {
        self.options.elasticsearch_mode
    }
}

/// The hook `app-core`'s `HistoryApi` calls when this plugin is enabled.
pub struct ElasticsearchHistorySource {
    app: app_core::application::Application,
}

impl ElasticsearchHistorySource {
    pub fn new(app: app_core::application::Application) -> Self {
        ElasticsearchHistorySource { app }
    }
}

impl app_core::database_api::AccountHistorySource for ElasticsearchHistorySource {
    fn get_account_history(
        &self,
        account: AccountId,
        stop: OperationHistoryId,
        limit: u64,
        start: OperationHistoryId,
    ) -> Result<Vec<OperationHistoryObject>, app_core::database_api::ApiError> {
        let result = self.app.with_plugin_as::<
            crate::elasticsearch_plugin::ElasticsearchPlugin,
            _,
        >("elasticsearch", |plugin| {
            plugin
                .my
                .get_account_history(account, stop, limit, start)
        });
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(app_core::database_api::ApiError::assert(error.to_string())),
            Err(error) => Err(app_core::database_api::ApiError::assert(error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::io::Write;
    use std::thread;

    use platform_net::http::{Connection, Request};
    use platform_net::ip::Endpoint;
    use platform_net::tcp_socket::TcpServer;
    use util_elasticsearch_client::elasticsearch::EsClient;

    fn loopback(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    fn reply(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn serve(replies: Vec<String>) -> (u16, thread::JoinHandle<Vec<Request>>) {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback(0)).unwrap();
        let port = server.get_port().unwrap();
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let mut connection = Connection::new();
                server.accept(connection.get_socket()).unwrap();
                requests.push(connection.read_request().unwrap());
                connection
                    .get_socket()
                    .write_all(reply.as_bytes())
                    .unwrap();
                connection.get_socket().flush().unwrap();
            }
            requests
        });
        (port, handle)
    }

    fn source_json(operation_id: &str) -> String {
        let op = r#"[0,{"fee":{"amount":1,"asset_id":"1.3.0"},"from":"1.2.0","to":"1.2.1","amount":{"amount":5,"asset_id":"1.3.0"},"extensions":[]}]"#;
        let result = r#"[0,{}]"#;
        format!(
            r#"{{"account_history":{{"id":"2.9.0","account":"1.2.0","operation_id":"{operation_id}","sequence":1,"next":"2.9.0"}},"operation_history":{{"trx_in_block":2,"op_in_trx":1,"virtual_op":3,"is_virtual":false,"fee_payer":"1.2.0","op":{},"operation_result":{},"op_object":null,"operation_result_object":null}},"block_data":{{"block_num":7,"block_time":"2020-05-17T00:00:00","trx_id":"abc"}}}}"#,
            json_quote(op),
            json_quote(result)
        )
    }

    /// The JSON string form of a raw JSON text (escaping the quotes).
    fn json_quote(text: &str) -> String {
        let variant = Variant::String(text.to_string());
        json::to_string(&variant).unwrap()
    }

    #[test]
    fn operation_by_id_query_has_the_cpp_text() {
        let query = operation_by_id_query("1.11.5");
        assert!(query.contains(r#""account_history.operation_id": "1.11.5""#), "{query}");
        assert!(query.contains(r#""match":"#), "{query}");
    }

    #[test]
    fn account_history_query_formats_the_range() {
        let account = AccountId::new(2).unwrap();
        let query =
            account_history_query(account, OperationHistoryId::default(), 4, OperationHistoryId::new(9).unwrap());
        assert!(query.contains(r#""size": 4"#), "{query}");
        assert!(
            query.contains(r#""query": "account_history.account: 1.2.2 AND operation_id_num: [0 TO 9]""#),
            "{query}"
        );
        assert!(query.contains(r#""sort" : [{ "operation_id_num" : {"order" : "desc"}}]"#), "{query}");

        // A non-zero stop is exclusive.
        let query = account_history_query(
            account,
            OperationHistoryId::new(3).unwrap(),
            7,
            OperationHistoryId::new(9).unwrap(),
        );
        assert!(
            query.contains(r#""query": "account_history.account: 1.2.2 AND operation_id_num: {3 TO 9]""#),
            "{query}"
        );
    }

    #[test]
    fn from_es_to_operation_rebuilds_the_object() {
        let source = json::from_string(&source_json("1.11.5")).unwrap();
        let operation = from_es_to_operation(&source).unwrap();
        assert_eq!(operation.base.id.to_string(), "1.11.5");
        assert_eq!(operation.block_num, 7);
        // The C++ quirk: virtual_op (3) lands in trx_in_block.
        assert_eq!(operation.trx_in_block, 3);
        assert_eq!(operation.op_in_trx, 1);
        assert!(!operation.is_virtual);
        assert_eq!(operation.block_time.sec_since_epoch(), 1_589_673_600);
        assert!(matches!(operation.op, Operation::Transfer(_)));
    }

    #[test]
    fn get_operation_by_id_queries_and_parses() {
        let body = format!(
            r#"{{"hits":{{"total":1,"hits":[{{"_source":{}}}]}}}}"#,
            source_json("1.11.5")
        );
        let (port, handle) = serve(vec![reply(200, &body)]);
        let mut my = ElasticsearchPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));

        let operation = my
            .get_operation_by_id(OperationHistoryId::new(5).unwrap())
            .unwrap();
        assert_eq!(operation.base.id.to_string(), "1.11.5");

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/bitshares-*/_search");
        let query = String::from_utf8_lossy(&requests[0].body).into_owned();
        assert!(query.contains("1.11.5"), "{query}");
    }

    #[test]
    fn get_account_history_checks_status_and_reads_es7_totals() {
        let hits = format!(
            r#"{{"hits":{{"total":{{"value":2,"relation":"eq"}},"hits":[{{"_source":{}}},{{"_source":{}}}]}}}}"#,
            source_json("1.11.5"),
            source_json("1.11.3")
        );
        let (port, handle) = serve(vec![
            // check_status.
            reply(200, "{}"),
            // The query.
            reply(200, &hits),
        ]);
        let mut my = ElasticsearchPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));

        let history = my
            .get_account_history(
                AccountId::new(0).unwrap(),
                OperationHistoryId::default(),
                2,
                OperationHistoryId::new(9).unwrap(),
            )
            .unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].base.id.to_string(), "1.11.5");
        assert_eq!(history[1].base.id.to_string(), "1.11.3");

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].path, "/_nodes");
        assert_eq!(requests[1].path, "/bitshares-*/_search");
    }

    #[test]
    fn get_account_history_accepts_a_plain_total_and_the_limit() {
        // ES-6 style total, clipped by the limit.
        let hits = format!(
            r#"{{"hits":{{"total":5,"hits":[{{"_source":{}}},{{"_source":{}}}]}}}}"#,
            source_json("1.11.5"),
            source_json("1.11.3")
        );
        let (port, handle) = serve(vec![reply(200, "{}"), reply(200, &hits)]);
        let mut my = ElasticsearchPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        let history = my
            .get_account_history(
                AccountId::new(0).unwrap(),
                OperationHistoryId::default(),
                2,
                OperationHistoryId::new(9).unwrap(),
            )
            .unwrap();
        assert_eq!(history.len(), 2);
        handle.join().unwrap();
    }

    #[test]
    fn get_account_history_returns_empty_when_es_is_down() {
        let (port, handle) = serve(vec![reply(500, "")]);
        let mut my = ElasticsearchPluginImpl::new();
        my.es = Some(EsClient::new(&format!("http://127.0.0.1:{port}/"), ""));
        let history = my
            .get_account_history(
                AccountId::new(0).unwrap(),
                OperationHistoryId::default(),
                2,
                OperationHistoryId::new(9).unwrap(),
            )
            .unwrap();
        assert!(history.is_empty());
        handle.join().unwrap();
    }

    #[test]
    fn the_running_mode_is_the_option() {
        let mut my = ElasticsearchPluginImpl::new();
        assert_eq!(my.get_running_mode(), Mode::OnlySave);
        my.options.elasticsearch_mode = Mode::All;
        assert_eq!(my.get_running_mode(), Mode::All);
    }
}
