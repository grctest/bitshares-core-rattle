//! The real websocket JSON-RPC implementation of [`RemoteNode`].
//!
//! `cli_wallet` in C++ connects to `--server-rpc-endpoint` with
//! `fc::http::websocket_client`, wraps it in `fc::rpc::websocket_api_connection`
//! and obtains the node's API objects through `login_api` (login_api itself is
//! API set 1; `login.database()`, `login.history()` and
//! `login.network_broadcast()` return the lazily allocated API set ids).
//!
//! This port speaks the same wire protocol: JSON-RPC `call` messages carrying
//! `[api_id, method_name, [args...]]`, and `callback`/`notice` messages from
//! the server for callback arguments.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_base::time::TimePointSec;
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;
use platform_net::websocket::{Message, WebSocket};
use protocol::asset::asset::Asset;
use protocol::asset::fee_schedule::FeeSchedule as ProtocolFeeSchedule;
use protocol::core::transaction::SignedTransaction;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::public_key::PublicKeyType;

use crate::error::{WalletError, WalletResult};
use crate::objects::{JsonObject, MAX_DEPTH};
use crate::remote::{FeeSchedule, RemoteNode};

/// API set 1 in `application_impl::new_connection` is `login_api`.
pub const LOGIN_API_ID: u32 = 1;

/// The websocket JSON-RPC connection state.
struct RpcClient {
    socket: WebSocket,
    next_id: u64,
    callbacks: Vec<Option<Rc<dyn Fn(&Variant)>>>,
}

impl RpcClient {
    fn connect(endpoint: &str) -> WalletResult<Self> {
        let socket = WebSocket::connect(endpoint, &[]).map_err(|error| {
            WalletError::Remote(format!("unable to connect to {endpoint}: {error}"))
        })?;
        Ok(RpcClient {
            socket,
            next_id: 0,
            callbacks: Vec::new(),
        })
    }

    fn recv_text(&mut self) -> WalletResult<String> {
        loop {
            match self
                .socket
                .recv_auto()
                .map_err(|error| WalletError::Remote(error.to_string()))?
            {
                Message::Text(text) => return Ok(text),
                Message::Binary(data) => {
                    return String::from_utf8(data)
                        .map_err(|_| WalletError::Remote("binary RPC message".to_string()))
                }
                Message::Close(_) => {
                    return Err(WalletError::Remote("the node closed the connection".into()))
                }
                Message::Ping(_) | Message::Pong(_) => continue,
            }
        }
    }

    /// Send one `call` request and wait for its response, dispatching any
    /// callbacks/notices that arrive in between.
    fn call(&mut self, api_id: u32, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = MutableVariantObject::new();
        request
            .set("id", Variant::from(id))
            .set("method", Variant::from("call"))
            .set(
                "params",
                Variant::Array(vec![
                    Variant::from(api_id),
                    Variant::from(method),
                    Variant::Array(params),
                ]),
            )
            .set("jsonrpc", Variant::from("2.0"));
        let text = json::to_string(&request.as_variant())
            .map_err(|error| WalletError::Json(error.message()))?;
        self.socket
            .send_text(&text)
            .map_err(|error| WalletError::Remote(error.to_string()))?;

        loop {
            let reply = self.recv_text()?;
            let value = json::from_string(&reply)
                .map_err(|error| WalletError::Json(error.message()))?;
            let object = value.get_object()?;
            if let Some(method_value) = object.get("method") {
                let method_value = method_value.as_string()?;
                if method_value == "callback" || method_value == "notice" {
                    let params = object
                        .get("params")
                        .ok_or_else(|| WalletError::Remote("malformed callback".to_string()))?
                        .get_array()?;
                    if params.len() == 2 {
                        let callback_id = params[0].as_uint64().unwrap_or(u64::MAX) as usize;
                        // The server sends the callback's arguments as an array.
                        let argument = params[1]
                            .get_array()
                            .ok()
                            .and_then(|items| items.first().cloned())
                            .unwrap_or_else(|| params[1].clone());
                        let callback = self
                            .callbacks
                            .get(callback_id)
                            .and_then(|entry| entry.clone());
                        if let Some(callback) = callback {
                            callback(&argument);
                        }
                    }
                    continue;
                }
                continue;
            }
            let reply_id = object
                .get("id")
                .ok_or_else(|| WalletError::Remote("RPC response has no id".to_string()))?
                .as_uint64()?;
            if reply_id != id {
                continue;
            }
            if let Some(error) = object.get("error") {
                let error = error.get_object()?;
                let code = error
                    .get("code")
                    .and_then(|value| value.as_int64().ok())
                    .unwrap_or(0);
                let message = error
                    .get("message")
                    .and_then(|value| value.as_string().ok())
                    .unwrap_or_else(|| "RPC error".to_string());
                return Err(WalletError::Remote(format!("{code}: {message}")));
            }
            return Ok(object.get("result").cloned().unwrap_or(Variant::Null));
        }
    }

    fn add_callback(&mut self, callback: Rc<dyn Fn(&Variant)>) -> u64 {
        let id = self.callbacks.len() as u64;
        self.callbacks.push(Some(callback));
        id
    }

    /// Check the socket without blocking. A readable EOF means the node
    /// closed the connection; a pending notice/ping is not a disconnect.
    fn is_connected(&mut self) -> bool {
        if self.socket.is_closed() {
            return false;
        }
        let stream = self.socket.stream();
        if stream.set_nonblocking(true).is_err() {
            return false;
        }
        let mut probe = [0u8; 1];
        let result = stream.peek(&mut probe);
        let _ = stream.set_nonblocking(false);
        match result {
            Ok(0) => false,
            // A server-to-client close frame is unmasked and starts with
            // FIN|close (0x88). Leave it unread; the transport is closing.
            Ok(_) => probe[0] != 0x88,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                true
            }
            Err(_) => false,
        }
    }
}

/// The API set ids the wallet obtained from `login_api`.
#[derive(Clone, Copy, Debug)]
struct ApiIds {
    database: u32,
    history: u32,
    network_broadcast: u32,
    network_node: Option<u32>,
    custom_operations: Option<u32>,
    debug: Option<u32>,
}

/// A [`RemoteNode`] connected to a live `witness_node` over its websocket
/// JSON-RPC endpoint.
pub struct WebsocketRemote {
    client: RefCell<RpcClient>,
    apis: ApiIds,
}

impl WebsocketRemote {
    /// Connect and perform the `login_api::login(user, password)` handshake,
    /// then resolve the API sets the wallet uses.
    pub fn connect(endpoint: &str, user: &str, password: &str) -> WalletResult<Self> {
        let client = RpcClient::connect(endpoint)?;
        let remote = WebsocketRemote {
            client: RefCell::new(client),
            apis: ApiIds {
                database: 0,
                history: 0,
                network_broadcast: 0,
                network_node: None,
                custom_operations: None,
                debug: None,
            },
        };
        let result = remote.call_login("login", vec![
            Variant::String(user.to_string()),
            Variant::String(password.to_string()),
        ])?;
        match result {
            Variant::Bool(true) => {}
            Variant::Uint64(1) => {}
            _ => {
                return Err(WalletError::Assert(
                    "Failed to log in to API server".to_string(),
                ))
            }
        }
        let database = remote.resolve_api("database")?;
        let history = remote.resolve_api("history")?;
        let network_broadcast = remote.resolve_api("network_broadcast")?;
        let network_node = remote.try_resolve_api("network_node");
        let custom_operations = remote.try_resolve_api("custom_operations");
        let debug = remote.try_resolve_api("debug");
        // `api` is immutable after creation; rebuild with the resolved ids.
        let mut remote = remote;
        remote.apis = ApiIds {
            database,
            history,
            network_broadcast,
            network_node,
            custom_operations,
            debug,
        };
        Ok(remote)
    }

    /// Build from an already connected websocket (tests).
    pub fn from_socket(socket: WebSocket) -> WalletResult<Self> {
        let client = RpcClient {
            socket,
            next_id: 0,
            callbacks: Vec::new(),
        };
        let remote = WebsocketRemote {
            client: RefCell::new(client),
            apis: ApiIds {
                database: 0,
                history: 0,
                network_broadcast: 0,
                network_node: None,
                custom_operations: None,
                debug: None,
            },
        };
        Ok(remote)
    }

    fn call_login(&self, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        self.client
            .borrow_mut()
            .call(LOGIN_API_ID, method, params)
    }

    fn resolve_api(&self, method: &str) -> WalletResult<u32> {
        let value = self.call_login(method, Vec::new())?;
        Ok(value
            .as_uint64()
            .map_err(|_| WalletError::Remote(format!("login.{method} returned a bad id")))? as u32)
    }

    fn try_resolve_api(&self, method: &str) -> Option<u32> {
        let value = self.call_login(method, Vec::new()).ok()?;
        value.as_uint64().ok().map(|id| id as u32)
    }

    fn call(&self, api_id: u32, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        self.client.borrow_mut().call(api_id, method, params)
    }

    fn call_db(&self, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        self.call(self.apis.database, method, params)
    }

    fn call_history(&self, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        self.call(self.apis.history, method, params)
    }

    fn call_broadcast(&self, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        self.call(self.apis.network_broadcast, method, params)
    }

    fn call_network(&self, method: &str, params: Vec<Variant>) -> WalletResult<Variant> {
        let api = self.apis.network_node.ok_or_else(|| {
            WalletError::Unsupported("network node API is not available".to_string())
        })?;
        self.call(api, method, params)
    }
}

fn as_variant<T: ToVariant + ?Sized>(value: &T) -> WalletResult<Variant> {
    value
        .to_variant(MAX_DEPTH)
        .map_err(|error| WalletError::Json(error.message()))
}

fn from_variant<T: FromVariant>(value: &Variant) -> WalletResult<T> {
    T::from_variant(value, MAX_DEPTH)
        .map_err(|error| WalletError::Json(error.message()))
}

fn string_array(values: &[String]) -> Variant {
    Variant::Array(values.iter().map(|value| Variant::string(value.clone())).collect())
}

fn optional_objects(value: &Variant) -> WalletResult<Vec<Option<Variant>>> {
    Ok(value
        .get_array()?
        .iter()
        .map(|entry| if entry.is_null() { None } else { Some(entry.clone()) })
        .collect())
}

fn optional_from_variant(value: &Variant) -> WalletResult<Option<Variant>> {
    if value.is_null() {
        Ok(None)
    } else {
        Ok(Some(value.clone()))
    }
}

/// A C++ `std::map`/`pp::flat_map` crosses JSON-RPC as an array of
/// `[key, value]` pairs (fc's map variant conversion). Accept an object too so
/// mock servers can use the simpler shape.
fn variant_map_to_pairs(value: &Variant) -> WalletResult<Vec<(String, Variant)>> {
    if let Ok(object) = value.get_object() {
        return Ok(object
            .iter()
            .map(|entry| (entry.key().to_string(), entry.value().clone()))
            .collect());
    }
    let mut result = Vec::new();
    for entry in value.get_array()? {
        let pair = entry.get_array()?;
        if pair.len() != 2 {
            return Err(WalletError::Remote(
                "expected a [key, value] map pair".to_string(),
            ));
        }
        result.push((pair[0].as_string()?.to_string(), pair[1].clone()));
    }
    Ok(result)
}

fn string_map_to_pairs(value: &Variant) -> WalletResult<Vec<(String, String)>> {
    let mut result = Vec::new();
    for (key, value) in variant_map_to_pairs(value)? {
        result.push((key, from_variant(&value)?));
    }
    Ok(result)
}

impl RemoteNode for WebsocketRemote {
    fn is_connected(&self) -> bool {
        self.client.borrow_mut().is_connected()
    }

    fn get_chain_id(&self) -> WalletResult<String> {
        from_variant(&self.call_db("get_chain_id", Vec::new())?)
    }

    fn get_chain_properties(&self) -> WalletResult<Variant> {
        self.call_db("get_chain_properties", Vec::new())
    }

    fn get_global_properties(&self) -> WalletResult<Variant> {
        self.call_db("get_global_properties", Vec::new())
    }

    fn get_dynamic_global_properties(&self) -> WalletResult<Variant> {
        self.call_db("get_dynamic_global_properties", Vec::new())
    }

    fn get_objects(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        let value = self.call_db("get_objects", vec![string_array(ids)])?;
        optional_objects(&value)
    }

    fn lookup_account_names(&self, names: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        let value = self.call_db("lookup_account_names", vec![string_array(names)])?;
        optional_objects(&value)
    }

    fn lookup_accounts(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<(String, String)>> {
        let value = self.call_db(
            "lookup_accounts",
            vec![
                Variant::string(lowerbound),
                Variant::from(limit as u64),
                Variant::Null,
            ],
        )?;
        string_map_to_pairs(&value)
    }

    fn get_account_balances(&self, account: &str, assets: &[String]) -> WalletResult<Vec<Asset>> {
        let value = self.call_db(
            "get_account_balances",
            vec![Variant::string(account), string_array(assets)],
        )?;
        let items = value.get_array()?;
        items.iter().map(from_variant).collect()
    }

    fn list_assets(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let value = self.call_db(
            "list_assets",
            vec![
                Variant::string(lowerbound),
                Variant::from(limit as u64),
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_account_count(&self) -> WalletResult<u64> {
        from_variant(&self.call_db("get_account_count", Vec::new())?)
    }

    fn get_asset_count(&self) -> WalletResult<u64> {
        from_variant(&self.call_db("get_asset_count", Vec::new())?)
    }

    fn get_limit_orders(&self, a: &str, b: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let value = self.call_db(
            "get_limit_orders",
            vec![
                Variant::string(a),
                Variant::string(b),
                Variant::from(limit as u64),
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_call_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let value = self.call_db(
            "get_call_orders",
            vec![Variant::string(a), Variant::from(limit as u64)],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_settle_orders(&self, a: &str, limit: u32) -> WalletResult<Vec<Variant>> {
        let value = self.call_db(
            "get_settle_orders",
            vec![Variant::string(a), Variant::from(limit as u64)],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_collateral_bids(&self, a: &str, limit: u32, start: u32) -> WalletResult<Vec<Variant>> {
        let value = self.call_db(
            "get_collateral_bids",
            vec![
                Variant::string(a),
                Variant::from(limit as u64),
                Variant::from(start as u64),
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_account_limit_orders(
        &self,
        name_or_id: &str,
        base: &str,
        quote: &str,
        limit: u32,
        ostart_id: Option<String>,
        ostart_price: Option<Variant>,
    ) -> WalletResult<Vec<Variant>> {
        let start_id = match ostart_id {
            Some(id) => Variant::string(id),
            None => Variant::Null,
        };
        let start_price = ostart_price.unwrap_or(Variant::Null);
        let value = self.call_db(
            "get_account_limit_orders",
            vec![
                Variant::string(name_or_id),
                Variant::string(base),
                Variant::string(quote),
                Variant::from(limit as u64),
                start_id,
                start_price,
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_full_accounts(
        &self,
        names: &[String],
        subscribe: bool,
    ) -> WalletResult<Vec<(String, Variant)>> {
        let value = self.call_db(
            "get_full_accounts",
            vec![string_array(names), Variant::Bool(subscribe)],
        )?;
        variant_map_to_pairs(&value)
    }

    fn get_balance_objects(&self, addrs: &[protocol::types::address::Address]) -> WalletResult<Vec<Variant>> {
        let addresses = addrs.to_vec();
        let value = self.call_db("get_balance_objects", vec![as_variant(&addresses)?])?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_witnesses(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        let value = self.call_db("get_witnesses", vec![string_array(ids)])?;
        optional_objects(&value)
    }

    fn get_committee_members(&self, ids: &[String]) -> WalletResult<Vec<Option<Variant>>> {
        let value = self.call_db("get_committee_members", vec![string_array(ids)])?;
        optional_objects(&value)
    }

    fn lookup_witness_accounts(&self, lowerbound: &str, limit: u32) -> WalletResult<Vec<(String, String)>> {
        let value = self.call_db(
            "lookup_witness_accounts",
            vec![
                Variant::string(lowerbound),
                Variant::from(u64::from(limit)),
            ],
        )?;
        string_map_to_pairs(&value)
    }

    fn lookup_committee_member_accounts(
        &self,
        lowerbound: &str,
        limit: u32,
    ) -> WalletResult<Vec<(String, String)>> {
        let value = self.call_db(
            "lookup_committee_member_accounts",
            vec![
                Variant::string(lowerbound),
                Variant::from(u64::from(limit)),
            ],
        )?;
        string_map_to_pairs(&value)
    }

    fn get_witness_by_account(&self, account_name_or_id: &str) -> WalletResult<Option<Variant>> {
        let value = self.call_db(
            "get_witness_by_account",
            vec![Variant::string(account_name_or_id)],
        )?;
        optional_from_variant(&value)
    }

    fn get_committee_member_by_account(
        &self,
        account_name_or_id: &str,
    ) -> WalletResult<Option<Variant>> {
        let value = self.call_db(
            "get_committee_member_by_account",
            vec![Variant::string(account_name_or_id)],
        )?;
        optional_from_variant(&value)
    }

    fn get_key_references(&self, keys: &[PublicKeyType]) -> WalletResult<Vec<Vec<String>>> {
        let value = self.call_db(
            "get_key_references",
            vec![string_array(
                &keys.iter().map(|key| key.to_base58()).collect::<Vec<_>>(),
            )],
        )?;
        let arrays = value.get_array()?;
        let mut result = Vec::new();
        for array in arrays {
            result.push(
                array
                    .get_array()?
                    .iter()
                    .map(|value| from_variant(value))
                    .collect::<WalletResult<Vec<String>>>()?,
            );
        }
        Ok(result)
    }

    fn is_public_key_registered(&self, public_key: &str) -> WalletResult<bool> {
        from_variant(&self.call_db(
            "is_public_key_registered",
            vec![Variant::string(public_key)],
        )?)
    }

    fn get_potential_signatures(&self, tx: &SignedTransaction) -> WalletResult<Vec<PublicKeyType>> {
        let value = self.call_db("get_potential_signatures", vec![as_variant(tx)?])?;
        from_variant(&value)
    }

    fn get_required_signatures(
        &self,
        tx: &SignedTransaction,
        available_keys: &[PublicKeyType],
    ) -> WalletResult<Vec<PublicKeyType>> {
        let value = self.call_db(
            "get_required_signatures",
            vec![
                as_variant(tx)?,
                string_array(
                    &available_keys.iter().map(|key| key.to_base58()).collect::<Vec<_>>(),
                ),
            ],
        )?;
        from_variant(&value)
    }

    fn get_account_history_by_operations(
        &self,
        account: &str,
        operation_types: &[u16],
        start: u32,
        limit: u32,
    ) -> WalletResult<crate::results::AccountHistoryOperationDetail> {
        let value = self.call_history(
            "get_account_history_by_operations",
            vec![
                Variant::string(account),
                Variant::Array(
                    operation_types
                        .iter()
                        .map(|kind| Variant::from(u64::from(*kind)))
                        .collect(),
                ),
                Variant::from(u64::from(start)),
                Variant::from(u64::from(limit)),
            ],
        )?;
        let object = value.get_object()?;
        let total_count = object
            .get("total_count")
            .and_then(|value| value.as_uint64().ok())
            .unwrap_or(0) as u32;
        let operation_objs: Vec<Variant> = match object.get("operation_history_objs") {
            Some(value) => value.get_array()?.to_vec(),
            None => Vec::new(),
        };
        let mut details = Vec::new();
        for entry in &operation_objs {
            let op: crate::objects::OperationHistoryObject = from_variant(entry)?;
            let description = crate::results::history_operation(&op)
                .map(|operation| {
                    crate::operation_printer::OperationPrinter {
                        context: self,
                        result: None,
                        block_num: op.block_num().unwrap_or(0),
                        last_irreversible_block_num: 0,
                    }
                    .print(&operation)
                    .description
                })
                .unwrap_or_default();
            details.push(crate::results::OperationDetailEx {
                memo: String::new(),
                description,
                transaction_id: String::new(),
                op,
            });
        }
        let result_count = details.len() as u32;
        Ok(crate::results::AccountHistoryOperationDetail {
            total_count,
            result_count,
            details,
        })
    }

    fn broadcast_transaction_synchronous(&self, tx: &SignedTransaction) -> WalletResult<Variant> {
        self.call_broadcast("broadcast_transaction_synchronous", vec![as_variant(tx)?])
    }

    fn set_block_applied_callback(&self, callback: Rc<dyn Fn(&Variant)>) -> WalletResult<()> {
        let callback_id = self.client.borrow_mut().add_callback(callback);
        self.call_db(
            "set_block_applied_callback",
            vec![Variant::from(callback_id)],
        )?;
        Ok(())
    }

    fn get_blinded_balances(&self, commitments: &[String]) -> WalletResult<Vec<String>> {
        let value = self.call_db(
            "get_blinded_balances",
            vec![string_array(commitments)],
        )?;
        let mut result = Vec::new();
        for entry in value.get_array()? {
            let object = entry.get_object()?;
            if let Some(commitment) = object.get("commitment") {
                result.push(commitment.as_string()?);
            }
        }
        Ok(result)
    }

    fn verify_authority(&self, tx: &SignedTransaction) -> WalletResult<()> {
        let _: bool = from_variant(&self.call_db(
            "verify_authority",
            vec![as_variant(tx)?],
        )?)?;
        Ok(())
    }

    fn get_htlc(&self, id: &str) -> WalletResult<Option<Variant>> {
        let value = self.call_db(
            "get_htlc",
            vec![Variant::string(id), Variant::Bool(false)],
        )?;
        optional_from_variant(&value)
    }

    fn get_account_storage(&self, account: &str, catalog: &str) -> WalletResult<Vec<Variant>> {
        let api = self.apis.custom_operations.ok_or_else(|| {
            WalletError::Unsupported("custom operations API is not available".to_string())
        })?;
        let value = self.call(
            api,
            "get_storage_info",
            vec![
                Variant::string(account),
                Variant::string(catalog),
                Variant::Null,
                Variant::Null,
                Variant::Null,
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_account_history(
        &self,
        name: &str,
        stop: &str,
        limit: u32,
        start: &str,
    ) -> WalletResult<Vec<Variant>> {
        let value = self.call_history(
            "get_account_history",
            vec![
                Variant::string(name),
                Variant::string(stop),
                Variant::from(u64::from(limit)),
                Variant::string(start),
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_relative_account_history(
        &self,
        name: &str,
        stop: u32,
        limit: u32,
        start: u32,
    ) -> WalletResult<Vec<Variant>> {
        let value = self.call_history(
            "get_relative_account_history",
            vec![
                Variant::string(name),
                Variant::from(u64::from(stop)),
                Variant::from(u64::from(limit)),
                Variant::from(u64::from(start)),
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_market_history(
        &self,
        a: &str,
        b: &str,
        bucket: u32,
        start: u32,
        end: u32,
    ) -> WalletResult<Vec<Variant>> {
        let value = self.call_history(
            "get_market_history",
            vec![
                Variant::string(a),
                Variant::string(b),
                Variant::from(u64::from(bucket)),
                as_variant(&TimePointSec::new(start))?,
                as_variant(&TimePointSec::new(end))?,
            ],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_block(&self, num: u32) -> WalletResult<Option<Variant>> {
        let value = self.call_db("get_block", vec![Variant::from(u64::from(num))])?;
        optional_from_variant(&value)
    }

    fn get_order_book(&self, base: &str, quote: &str, limit: u32) -> WalletResult<Variant> {
        self.call_db(
            "get_order_book",
            vec![
                Variant::string(base),
                Variant::string(quote),
                Variant::from(u64::from(limit)),
            ],
        )
    }

    fn broadcast_transaction(&self, tx: &SignedTransaction) -> WalletResult<()> {
        self.call_broadcast("broadcast_transaction", vec![as_variant(tx)?])?;
        Ok(())
    }

    fn get_current_fees(&self) -> WalletResult<FeeSchedule> {
        let global = self.get_global_properties()?;
        let object = global.get_object()?;
        let parameters = object
            .get("parameters")
            .ok_or_else(|| WalletError::Remote("global properties have no parameters".into()))?
            .get_object()?;
        let fees = parameters
            .get("current_fees")
            .ok_or_else(|| WalletError::Remote("chain parameters have no current_fees".into()))?;
        let schedule: ProtocolFeeSchedule = from_variant(fees)?;
        Ok(FeeSchedule::from_protocol(schedule))
    }

    fn get_maximum_time_until_expiration(&self) -> WalletResult<u32> {
        let global = self.get_global_properties()?;
        let object = global.get_object()?;
        let parameters = object
            .get("parameters")
            .ok_or_else(|| WalletError::Remote("global properties have no parameters".into()))?
            .get_object()?;
        let value = parameters
            .get("maximum_time_until_expiration")
            .ok_or_else(|| WalletError::Remote("missing maximum_time_until_expiration".into()))?;
        Ok(value.as_uint64()? as u32)
    }

    fn network_add_nodes(&self, nodes: &[String]) -> WalletResult<()> {
        for node in nodes {
            self.call_network("add_node", vec![Variant::string(node.clone())])?;
        }
        Ok(())
    }

    fn network_get_connected_peers(&self) -> WalletResult<Vec<Variant>> {
        let value = self.call_network("get_connected_peers", Vec::new())?;
        Ok(value.get_array()?.to_vec())
    }

    fn get_vesting_balances(&self, account: &str) -> WalletResult<Vec<Variant>> {
        let value = self.call_db(
            "get_vesting_balances",
            vec![Variant::string(account)],
        )?;
        Ok(value.get_array()?.to_vec())
    }

    fn dbg_make_uia(&self, creator: &str, symbol: &str) -> WalletResult<()> {
        let api = self.apis.debug.ok_or_else(|| {
            WalletError::Unsupported("debug API is not available".to_string())
        })?;
        self.call(
            api,
            "debug_make_uia",
            vec![Variant::string(creator), Variant::string(symbol)],
        )?;
        Ok(())
    }

    fn dbg_make_mia(&self, creator: &str, symbol: &str) -> WalletResult<()> {
        let api = self.apis.debug.ok_or_else(|| {
            WalletError::Unsupported("debug API is not available".to_string())
        })?;
        self.call(
            api,
            "debug_make_mia",
            vec![Variant::string(creator), Variant::string(symbol)],
        )?;
        Ok(())
    }

    fn dbg_push_blocks(&self, src_filename: &str, count: u32) -> WalletResult<()> {
        let api = self.apis.debug.ok_or_else(|| {
            WalletError::Unsupported("debug API is not available".to_string())
        })?;
        self.call(
            api,
            "debug_push_blocks",
            vec![
                Variant::string(src_filename),
                Variant::from(u64::from(count)),
            ],
        )?;
        Ok(())
    }

    fn dbg_generate_blocks(&self, debug_wif_key: &str, count: u32) -> WalletResult<()> {
        let api = self.apis.debug.ok_or_else(|| {
            WalletError::Unsupported("debug API is not available".to_string())
        })?;
        self.call(
            api,
            "debug_generate_blocks",
            vec![
                Variant::string(debug_wif_key),
                Variant::from(u64::from(count)),
            ],
        )?;
        Ok(())
    }

    fn dbg_stream_json_objects(&self, filename: &str) -> WalletResult<()> {
        let api = self.apis.debug.ok_or_else(|| {
            WalletError::Unsupported("debug API is not available".to_string())
        })?;
        self.call(
            api,
            "debug_stream_json_objects",
            vec![Variant::string(filename)],
        )?;
        Ok(())
    }

    fn dbg_update_object(&self, update: &Variant) -> WalletResult<()> {
        let api = self.apis.debug.ok_or_else(|| {
            WalletError::Unsupported("debug API is not available".to_string())
        })?;
        self.call(api, "debug_update_object", vec![update.clone()])?;
        Ok(())
    }
}

impl crate::operation_printer::OperationContext for WebsocketRemote {
    fn account_name(&self, id: &AccountId) -> String {
        self.get_account_object(&id.to_string())
            .and_then(|account| account.name())
            .unwrap_or_else(|_| id.to_string())
    }

    fn asset_symbol(&self, id: &AssetId) -> String {
        self.get_asset_object(&id.to_string())
            .and_then(|asset| asset.symbol())
            .unwrap_or_else(|_| id.to_string())
    }

    fn asset_precision(&self, id: &AssetId) -> u8 {
        self.get_asset_object(&id.to_string())
            .and_then(|asset| asset.precision())
            .unwrap_or(0)
    }

    fn is_locked(&self) -> bool {
        true
    }

}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    #[test]
    fn live_websocket_reports_a_closed_peer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (ready_sender, ready_receiver) = std::sync::mpsc::channel();
        let (drop_sender, drop_receiver) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let websocket = WebSocket::accept(stream).unwrap();
            ready_sender.send(()).unwrap();
            let _ = drop_receiver.recv();
            let _ = websocket;
        });
        let socket = WebSocket::connect(&format!("ws://127.0.0.1:{port}"), &[]).unwrap();
        let remote = WebsocketRemote::from_socket(socket).unwrap();
        ready_receiver.recv().unwrap();
        assert!(remote.is_connected());
        drop(drop_sender);
        server.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while remote.is_connected() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!remote.is_connected());
    }
}

