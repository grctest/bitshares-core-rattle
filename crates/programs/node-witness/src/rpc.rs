//! The websocket RPC server and the API dispatch of `witness_node`.
//!
//! Migrated from `application_impl::reset_websocket_server`,
//! `application_impl::reset_websocket_tls_server` and
//! `application_impl::new_connection` in `libraries/app/application.cpp`,
//! together with the `fc::api<T>` registration that `fc::rpc` does for them.
//!
//! | C++ | Here |
//! |---|---|
//! | `reset_websocket_server`: `fc::http::websocket_server`, `listen`, `start_accept` | [`RpcServer::listen`] over [`platform_net::websocket::WebSocket`] |
//! | `new_connection`: `login_api`, the `Authorization` header, `register_api` sets 0 and 1 | [`ApiDispatcher::new`], [`connection_state`] |
//! | `fc::rpc::websocket_api_connection`'s `call`/`notice`/`callback` methods | [`connection_state`] |
//! | `reset_websocket_tls_server` | [`reset_websocket_tls_server`] |
//!
//! ## Deliberate differences
//!
//! - **TLS through OpenSSL FFI.** The TLS server is
//!   [`platform_net::tls::TlsAcceptor`], the same OpenSSL primitives the C++
//!   reached through Boost.Asio. `server-pem` is the certificate and key file;
//!   a missing one is the C++ warning.
//! - **Plain HTTP JSON-RPC fallback.** The C++ websocket server also answered
//!   ordinary HTTP requests (`on_http_handler`). The port uses
//!   [`platform_net::websocket::accept_or_http`] (and the TLS variant): an
//!   HTTP request is answered synchronously with the mapped JSON-RPC reply,
//!   while a WebSocket upgrade becomes an [`RpcConnection`].
//! - **Single-threaded driver.** The C++ runs the server on Boost.Asio with
//!   fibers and a thread pool. The port accepts non-blocking and serves one
//!   message per [`RpcConnection::serve_once`], so the program's loop can also
//!   drive signals and P2P. The application is `Rc`-based and not `Send`, so a
//!   worker thread could not touch it anyway.
//!
//!   The trade-offs of synchronous sockets: a client that connects and never
//!   sends its handshake holds the driver for up to [`HANDSHAKE_TIMEOUT`], and
//!   a client that stalls in the middle of a frame loses its connection
//!   (the socket is non-blocking, so the frame reader sees `WouldBlock`).
//!   The C++ serves both asynchronously. Replies are small, but a write can
//!   also fail with `WouldBlock` on a full socket buffer, with the same
//!   consequence.
//! - **Explicit API method tables.** `fc::api<T>` reflects every method of an
//!   API object; there is no reflection in the port. [`ApiDispatcher`]
//!   dispatches the `login_api` methods, lazily registers API set ids for
//!   every `login.*()` accessor, and forwards set 0/1 and the later sets to
//!   the explicit `call_method` tables in `app-core` and the plugin closures.
//!   The login access rules and default access policy follow the C++ ones.
//! - `fc::http::websocket_server`'s `Authorization` parsing is the one of
//!   `LoginApi::login_from_authorization_header`, already ported in app-core.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::time::Duration;

use app_core::api::{ApiSet, LoginApi};
use app_core::database_api::{ApiError, Callback};
use app_core::application::Application;
use app_core::config_util::{OptionsMap, GRAPHENE_MAX_NESTED_OBJECTS};
use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_io::json;
use platform_net::ip::Endpoint;
use platform_net::rpc::api_connection::{ApiConnection, ApiSetDispatcher};
use platform_net::rpc::state::{Request, RpcError, RpcState};
use platform_net::rpc::websocket_api::{response_to_http_reply, WebSocketApiConnection};
use protocol::core::transaction::{PrecomputableTransaction, SignedTransaction};
use platform_net::tcp_socket::{TcpServer, TcpSocket};
use platform_net::tls::TlsAcceptor;
use platform_net::transport::Stream;
use platform_net::websocket::{
    accept_or_http, accept_tls_or_http, HandshakeRequest, Message, ServerHandshake, WebSocket,
};

use crate::error::NodeWitnessError;

pub use platform_net::rpc::api_connection::{API_SET_DATABASE, API_SET_LOGIN};

/// The `rpc-endpoint` implicit value.
pub const DEFAULT_RPC_ENDPOINT: &str = "127.0.0.1:8090";

/// The `rpc-tls-endpoint` implicit value.
pub const DEFAULT_RPC_TLS_ENDPOINT: &str = "127.0.0.1:8089";

/// The `proxy-forwarded-for-header` implicit value.
pub const DEFAULT_PROXY_FORWARDED_FOR_HEADER: &str = "X-Forwarded-For-Client";

/// How long the server waits for a client's HTTP handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Map an API failure onto the JSON-RPC error space, keeping fc codes where
/// they exist.
///
/// Parameter conversion failures (`ApiError::Variant`, which wraps
/// `bad_cast_exception`) use JSON-RPC `-32602` invalid params, like the
/// `fc::variant` casts inside `fc::api<T>`. `FC_ASSERT` failures keep the
/// `assert_exception` code 10.
pub fn api_error(error: ApiError) -> RpcError {
    match error {
        ApiError::Assert(message) => RpcError::Assert(message),
        ApiError::Variant(error) => RpcError::Variant(error.message()),
        ApiError::ObjectId(error) => {
            RpcError::Variant(format!("object id error: {error}"))
        }
        ApiError::NotImplemented(what) => RpcError::NotPorted(what),
        other => RpcError::Assert(other.to_string()),
    }
}

/// One `optional<string>` parameter.
fn optional_string(value: Option<&Variant>) -> Result<Option<String>, RpcError> {
    match value {
        None | Some(Variant::Null) => Ok(None),
        Some(Variant::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(RpcError::InvalidParams(format!(
            "expected a string or null, got {}",
            other.get_type().name()
        ))),
    }
}

/// An API set a plugin provides: the name the login API knows it by and its
/// method table.
///
/// The plugin crates implement the methods, but `app-core` may not depend on
/// them, so the dispatcher holds the closure instead.
struct PluginApiSet {
    id: u32,
    name: &'static str,
    call: Rc<dyn Fn(&str, &[Variant]) -> Result<Variant, ApiError>>,
}

/// The `custom_operations_api` method table: the plugin's storage query.
fn custom_operations_call(
    app: &Application,
    method: &str,
    args: &[Variant],
) -> Result<Variant, ApiError> {
    use plugin_custom_operations::custom_objects::AccountStorageId;

    let text = |value: Option<&Variant>| -> Result<Option<String>, ApiError> {
        match value {
            None | Some(Variant::Null) => Ok(None),
            Some(Variant::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(ApiError::assert(format!(
                "expected a string or null, got {}",
                other.get_type().name()
            ))),
        }
    };

    match method {
        "get_storage_info" => {
            let account = text(args.first())?;
            let catalog = text(args.get(1))?;
            let key = text(args.get(2))?;
            let limit = match args.get(3) {
                None | Some(Variant::Null) => None,
                Some(value) => Some(
                    value
                        .as_uint64()
                        .map_err(|_| ApiError::assert("limit is a number"))? as u32,
                ),
            };
            let start_id = match args.get(4) {
                None | Some(Variant::Null) => None,
                Some(value) => {
                    let object = protocol::types::object_id::ObjectIdType::from_variant(
                        value,
                        GRAPHENE_MAX_NESTED_OBJECTS,
                    )
                    .map_err(ApiError::Variant)?;
                    Some(
                        AccountStorageId::from_object_id(object)
                            .map_err(|error| ApiError::assert(error.to_string()))?,
                    )
                }
            };
            let options = app.get_options();
            app.with_chain_database(|db| {
                plugin_custom_operations::storage_api::get_storage_info(
                    db,
                    &options,
                    account.as_deref(),
                    catalog.as_deref(),
                    key.as_deref(),
                    limit,
                    start_id,
                )
            })
            .ok_or_else(|| ApiError::assert("chain database is not operational"))?
            .map_err(|error| ApiError::assert(error.to_string()))?
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .map_err(ApiError::Variant)
        }
        other => Err(ApiError::assert(format!("unknown method {other}"))),
    }
}

/// `new_connection`'s API sets: the login API, logged in as the C++ does.
///
/// `authorization` is the HTTP `Authorization` header of the connection.
pub struct ApiDispatcher {
    app: Application,
    /// The registered API sets, in id order: the C++ connection's
    /// `register_api` calls.
    sets: Vec<(u32, ApiSet)>,
    /// The sets that plugin crates provide, after the `app-core` ones.
    plugin_sets: Vec<PluginApiSet>,
    /// Notices queued by API callbacks, `(callback id, params)`, sent by the
    /// connection after the current call.
    notices: Rc<RefCell<Vec<(u64, Vec<Variant>)>>>,
    /// The next API set id assigned by a lazy `login.*()` registration.
    next_api_id: u32,
}

impl ApiDispatcher {
    /// Build the API sets of a new connection and log in.
    ///
    /// The C++ `new_connection` registers only API sets 0 (database or dummy)
    /// and 1 (login). Further sets are registered lazily when the client calls
    /// the corresponding `login_api` method, each call assigning the next API
    /// set id. `plugin_sets` starts empty for the same reason.
    pub fn new(
        app: &Application,
        authorization: Option<&str>,
    ) -> Result<ApiDispatcher, ApiError> {
        let sets = app_core::api::new_connection(app, authorization)?;
        let next_api_id = sets.iter().map(|(id, _)| *id + 1).max().unwrap_or(0);
        Ok(ApiDispatcher {
            app: app.clone(),
            sets,
            plugin_sets: Vec::new(),
            notices: Rc::new(RefCell::new(Vec::new())),
            next_api_id,
        })
    }

    /// Allocate the next free API set id, as `fc::api_connection::register_api`.
    fn allocate_api_id(&mut self) -> u32 {
        let id = self.next_api_id;
        self.next_api_id += 1;
        id
    }

    /// Whether the logged-in user may call `name`.
    fn require_allowed(login: &LoginApi, name: &str) -> Result<(), RpcError> {
        if login.get_available_api_sets().iter().any(|api| api == name) {
            Ok(())
        } else {
            Err(api_error(ApiError::assert("Access denied")))
        }
    }

    /// Take the queued notices, to send them as `notice` messages.
    pub fn take_notices(&self) -> Vec<(u64, Vec<Variant>)> {
        std::mem::take(&mut *self.notices.borrow_mut())
    }

    /// The callback of a JSON-RPC callback id: it queues a notice with that
    /// id, as `fc::api` arguments did.
    fn callback(&self, id: u64) -> Callback {
        let notices = Rc::clone(&self.notices);
        Rc::new(move |value: &Variant| {
            notices.borrow_mut().push((id, vec![value.clone()]));
        })
    }

    /// The application the connection serves.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// The login API of the connection.
    pub fn login(&self) -> Option<&Rc<LoginApi>> {
        self.sets.iter().find_map(|(_, set)| match set {
            ApiSet::Login(login) => Some(login),
            _ => None,
        })
    }

    /// The registered API sets.
    pub fn sets(&self) -> &[(u32, ApiSet)] {
        &self.sets
    }

    /// `api_connection::receive_call(api_id, method_name, args)`.
    pub fn call(
        &mut self,
        api_set: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        if let Some(set) = self.plugin_sets.iter().find(|set| set.id == api_set) {
            return (set.call)(method_name, args).map_err(api_error);
        }
        match self
            .sets
            .iter()
            .find(|(id, _)| *id == api_set)
            .map(|(_, set)| set)
        {
            // API set 0: the explicit method table of the database API,
            // with the connection's callback registry.
            Some(ApiSet::Database(api)) => {
                let callback = |id: u64| self.callback(id);
                api.call_method_with(method_name, args, &callback)
                    .map_err(api_error)
            }
            // `new_connection` registers `dummy_api`, which has no methods.
            Some(ApiSet::Dummy(_)) => Err(RpcError::MethodNotFound(
                "the dummy_api has no methods".to_string(),
            )),
            // API set 2: the block API.
            Some(ApiSet::Block(api)) => api.call_method(method_name, args).map_err(api_error),
            // API set 3: the history API.
            Some(ApiSet::History(api)) => api.call_method(method_name, args).map_err(api_error),
            // API set 4: the asset API.
            Some(ApiSet::Asset(api)) => api.call_method(method_name, args).map_err(api_error),
            // API set 5: the crypto API.
            Some(ApiSet::Crypto(api)) => api.call_method(method_name, args).map_err(api_error),
            // API set 6: the orders API.
            Some(ApiSet::Orders(api)) => api.call_method(method_name, args).map_err(api_error),
            // API set 7: the network broadcast API.
            Some(ApiSet::NetworkBroadcast(api)) => {
                if method_name == "broadcast_transaction_with_callback" {
                    // `fc::api` converts the callback argument (an integer
                    // id) into a callback bound to the connection; the
                    // dispatcher's notice queue plays that role here, as it
                    // does for `set_subscribe_callback`.
                    let callback_id = args
                        .first()
                        .and_then(|arg| arg.as_uint64().ok())
                        .ok_or_else(|| {
                            RpcError::InvalidParams("expected a callback id".to_string())
                        })?;
                    let signed = SignedTransaction::from_variant(
                        args.get(1).unwrap_or(&Variant::Null),
                        GRAPHENE_MAX_NESTED_OBJECTS,
                    )
                    .map_err(|error| RpcError::Variant(error.message()))?;
                    api.broadcast_transaction_with_callback(
                        Some(self.callback(callback_id)),
                        &PrecomputableTransaction::new(signed),
                    )
                    .map(|_| Variant::Null)
                    .map_err(api_error)
                } else {
                    api.call_method(method_name, args).map_err(api_error)
                }
            }
            // API set 8: the network node API.
            Some(ApiSet::NetworkNode(api)) => api.call_method(method_name, args).map_err(api_error),
            // API set 1.
            Some(ApiSet::Login(_)) => self.call_login(method_name, args),
            None => Err(RpcError::Assert(format!(
                "no API set with id {api_set} is registered"
            ))),
        }
    }

    /// The methods of `fc::api<login_api>`.
    ///
    /// API sets above 1 are registered lazily when the matching method is
    /// called, exactly like `fc::api_connection::register_api`; each call
    /// allocates the next id.
    fn call_login(
        &mut self,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        let login = self
            .sets
            .iter()
            .find_map(|(_, set)| match set {
                ApiSet::Login(login) => Some(login.clone()),
                _ => None,
            })
            .ok_or_else(|| api_error(ApiError::assert("login API is not registered")))?;
        match method_name {
            "login" => {
                let user = optional_string(args.first())?;
                let password = optional_string(args.get(1))?;
                login
                    .login(user.as_deref(), password.as_deref())
                    .map_err(api_error)
            }
            "logout" => Ok(Variant::Bool(login.logout())),
            "get_info" => Ok(Variant::String(login.get_info())),
            "get_config" => {
                let config = login.get_config().map_err(api_error)?;
                config
                    .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
                    .map_err(|error| RpcError::Variant(error.message()))
            }
            "get_available_api_sets" => {
                let sets = login.get_available_api_sets();
                Ok(Variant::Array(
                    sets.iter().map(|name| Variant::String(name.clone())).collect(),
                ))
            }
            // Set 0 is the database API (or the dummy API). C++ checks the
            // access right in `login_api::database()`.
            "database" => {
                if login.is_database_api_allowed() {
                    Ok(Variant::Int64(i64::from(API_SET_DATABASE)))
                } else {
                    Err(api_error(ApiError::assert("Access denied")))
                }
            }
            "dummy" => Ok(Variant::Int64(i64::from(API_SET_DATABASE))),
            "block" => {
                let api = login.block().map_err(api_error)?;
                let id = self.allocate_api_id();
                self.sets.push((id, ApiSet::Block(api)));
                Ok(Variant::Int64(i64::from(id)))
            }
            "history" => {
                let api = login.history().map_err(api_error)?;
                let id = self.allocate_api_id();
                self.sets.push((id, ApiSet::History(api)));
                Ok(Variant::Int64(i64::from(id)))
            }
            "asset" => {
                let api = login.asset().map_err(api_error)?;
                let id = self.allocate_api_id();
                self.sets.push((id, ApiSet::Asset(api)));
                Ok(Variant::Int64(i64::from(id)))
            }
            "crypto" => {
                let api = login.crypto().map_err(api_error)?;
                let id = self.allocate_api_id();
                self.sets.push((id, ApiSet::Crypto(api)));
                Ok(Variant::Int64(i64::from(id)))
            }
            "orders" => {
                let orders = login.orders().map_err(api_error)?;
                let id = self.allocate_api_id();
                if self.app.get_plugin("grouped_orders").is_some() {
                    // The grouped orders plugin provides the real
                    // implementation of `orders_api`.
                    let app_for_call = self.app.clone();
                    self.plugin_sets.push(PluginApiSet {
                        id,
                        name: "orders",
                        call: Rc::new(move |method, args| {
                            plugin_grouped_orders::api::OrdersApi::new(&app_for_call)
                                .call_method(method, args)
                                .map_err(|error| ApiError::assert(error.to_string()))
                        }),
                    });
                } else {
                    self.sets.push((id, ApiSet::Orders(orders)));
                }
                Ok(Variant::Int64(i64::from(id)))
            }
            "network_broadcast" => {
                let api = login.network_broadcast().map_err(api_error)?;
                let id = self.allocate_api_id();
                self.sets.push((id, ApiSet::NetworkBroadcast(api)));
                Ok(Variant::Int64(i64::from(id)))
            }
            "network_node" => {
                let api = login.network_node().map_err(api_error)?;
                let id = self.allocate_api_id();
                self.sets.push((id, ApiSet::NetworkNode(api)));
                Ok(Variant::Int64(i64::from(id)))
            }
            "custom_operations" => {
                Self::require_allowed(&login, "custom_operations_api")?;
                if self.app.get_plugin("custom_operations").is_none() {
                    return Err(api_error(ApiError::assert(
                        "The custom_operations plugin is not enabled",
                    )));
                }
                let id = self.allocate_api_id();
                let app_for_call = self.app.clone();
                self.plugin_sets.push(PluginApiSet {
                    id,
                    name: "custom_operations",
                    call: Rc::new(move |method, args| {
                        custom_operations_call(&app_for_call, method, args)
                    }),
                });
                Ok(Variant::Int64(i64::from(id)))
            }
            "debug" => {
                Self::require_allowed(&login, "debug_api")?;
                if self.app.get_plugin("debug_witness").is_none() {
                    return Err(api_error(ApiError::assert(
                        "The debug_witness plugin is not enabled",
                    )));
                }
                let id = self.allocate_api_id();
                let app_for_call = self.app.clone();
                self.plugin_sets.push(PluginApiSet {
                    id,
                    name: "debug",
                    call: Rc::new(move |method, args| {
                        plugin_debug_witness::debug_api::DebugApi::new(&app_for_call)
                            .call_method(method, args)
                            .map_err(|error| ApiError::assert(error.to_string()))
                    }),
                });
                Ok(Variant::Int64(i64::from(id)))
            }
            other => Err(RpcError::MethodNotFound(other.to_string())),
        }
    }
}

impl ApiSetDispatcher for ApiDispatcher {
    fn receive_call(
        &mut self,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        self.call(api_id, method_name, args)
    }
}

/// The method table of one connection: the three methods
/// `websocket_api_connection` adds, plus the API-set fallback.
pub fn connection_state(dispatcher: ApiDispatcher) -> RpcState {
    let connection = ApiConnection::with_max_depth(dispatcher, GRAPHENE_MAX_NESTED_OBJECTS);
    WebSocketApiConnection::new(connection).into_state()
}

fn is_would_block(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// One accepted RPC connection.
pub struct RpcConnection {
    websocket: WebSocket,
    api: WebSocketApiConnection<ApiDispatcher>,
    forward_header: Option<String>,
}

/// What one [`RpcConnection::serve_once`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    /// A message was read and handled.
    Handled,
    /// Nothing was ready.
    Idle,
    /// The peer closed the connection.
    Closed,
}

impl RpcConnection {
    /// The peer's address, or the forwarding header's value when the server
    /// was configured with one.
    pub fn remote_endpoint_string(&self) -> io::Result<String> {
        match &self.forward_header {
            Some(header) => self.websocket.forwarded_remote_endpoint_string(header),
            None => self.websocket.remote_endpoint_string(),
        }
    }

    /// The underlying websocket.
    pub fn websocket(&self) -> &WebSocket {
        &self.websocket
    }

    /// The underlying websocket, mutably.
    pub fn websocket_mut(&mut self) -> &mut WebSocket {
        &mut self.websocket
    }

    /// The method table.
    pub fn state(&self) -> &RpcState {
        self.api.state()
    }

    /// The method table, mutably.
    pub fn state_mut(&mut self) -> &mut RpcState {
        self.api.state_mut()
    }

    /// Set the underlying stream's blocking mode.
    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        self.websocket.stream().set_nonblocking(nonblocking)
    }

    /// Handle one text message and return the reply, if there is one.
    pub fn handle_text(&mut self, text: &str) -> Result<Option<String>, json::Error> {
        let response = self.api.on_message(text);
        if response.is_empty() {
            return Ok(None);
        }
        response.encode().map(Some)
    }

    /// Send the notices that API callbacks queued, as `notice` messages.
    pub fn flush_notices(&mut self) -> io::Result<()> {
        let notices = self
            .api
            .api_connection()
            .borrow()
            .dispatcher()
            .take_notices();
        for (id, params) in notices {
            let request = Request::new(
                None,
                "notice",
                vec![Variant::Uint64(id), Variant::Array(params)],
            );
            let text = request
                .encode()
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
            self.websocket.send_text(&text)?;
        }
        Ok(())
    }

    /// Read one message if one is ready and answer it.
    pub fn serve_once(&mut self) -> io::Result<ConnectionState> {
        // Callbacks may have queued notices since the last pass.
        self.flush_notices()?;
        // Peek first so a timeout can never cut a frame in half: the stream
        // is non-blocking and a partial message would corrupt the connection.
        let mut probe = [0u8; 1];
        match self.websocket.stream().peek(&mut probe) {
            Ok(0) => return Ok(ConnectionState::Closed),
            Ok(_) => {}
            Err(error) if is_would_block(&error) => return Ok(ConnectionState::Idle),
            Err(error) => return Err(error),
        }

        match self.websocket.recv_auto() {
            Ok(Message::Text(text)) => {
                self.reply(&text)?;
                Ok(ConnectionState::Handled)
            }
            // fc's on_message takes a std::string, so websocketpp hands it
            // binary payloads too.
            Ok(Message::Binary(data)) => {
                let text = String::from_utf8_lossy(&data).into_owned();
                self.reply(&text)?;
                Ok(ConnectionState::Handled)
            }
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => Ok(ConnectionState::Handled),
            Ok(Message::Close(_)) => {
                let _ = self.websocket.send_close(None, "");
                Ok(ConnectionState::Closed)
            }
            Err(error) if is_would_block(&error) => Ok(ConnectionState::Idle),
            Err(error) => Err(error),
        }
    }

    fn reply(&mut self, text: &str) -> io::Result<()> {
        let response = self.api.on_message(text);
        if response.is_empty() {
            return Ok(());
        }
        match response.encode() {
            Ok(reply) => self.websocket.send_text(&reply),
            Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, error.to_string())),
        }
    }
}

/// The listening websocket RPC server.
pub struct RpcServer {
    listener: TcpServer,
    app: Application,
    forward_header: Option<String>,
    /// The TLS acceptor of `rpc-tls-endpoint`, when TLS is configured.
    tls: Option<TlsAcceptor>,
}

impl RpcServer {
    /// Listen on `endpoint`; the listener is non-blocking so a driver can poll
    /// it with [`RpcServer::accept_once`].
    pub fn listen(
        app: &Application,
        endpoint: Endpoint,
        forward_header: Option<String>,
    ) -> io::Result<RpcServer> {
        Self::listen_with(app, endpoint, forward_header, None)
    }

    /// `websocket_tls_server`: listen and run every accepted connection
    /// through `acceptor` first.
    pub fn listen_tls(
        app: &Application,
        endpoint: Endpoint,
        forward_header: Option<String>,
        acceptor: TlsAcceptor,
    ) -> io::Result<RpcServer> {
        Self::listen_with(app, endpoint, forward_header, Some(acceptor))
    }

    fn listen_with(
        app: &Application,
        endpoint: Endpoint,
        forward_header: Option<String>,
        tls: Option<TlsAcceptor>,
    ) -> io::Result<RpcServer> {
        let mut listener = TcpServer::new();
        listener.listen_endpoint(endpoint)?;
        if let Some(listener) = listener.listener() {
            listener.set_nonblocking(true)?;
        }
        Ok(RpcServer {
            listener,
            app: app.clone(),
            forward_header,
            tls,
        })
    }

    /// The bound endpoint (useful with port 0).
    pub fn local_endpoint(&self) -> io::Result<Endpoint> {
        self.listener.get_local_endpoint()
    }

    /// `close()`.
    pub fn close(&mut self) {
        self.listener.close();
    }

    /// The application the server serves.
    pub fn app(&self) -> &Application {
        &self.app
    }

    /// Accept one connection and perform the WebSocket handshake, or `None`
    /// when nobody is waiting.
    pub fn accept_once(&mut self) -> io::Result<Option<RpcConnection>> {
        let mut socket = TcpSocket::new();
        match self.listener.accept(&mut socket) {
            Ok(()) => {}
            Err(error) if is_would_block(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
        let stream = socket.take_stream().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "accepted socket has no stream")
        })?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let handshake = match &self.tls {
            Some(acceptor) => accept_tls_or_http(stream, acceptor, &[])?,
            None => accept_or_http(Stream::tcp(stream), &[])?,
        };
        let websocket = match handshake {
            ServerHandshake::WebSocket(websocket) => websocket,
            ServerHandshake::Http { stream, request } => {
                self.handle_http_request(stream, request)?;
                return Ok(None);
            }
        };
        let authorization = websocket
            .get_request_header("Authorization")
            .map(str::to_string);
        let dispatcher = ApiDispatcher::new(&self.app, authorization.as_deref())
            .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error.to_string()))?;
        let connection = RpcConnection {
            websocket,
            api: WebSocketApiConnection::new(ApiConnection::with_max_depth(
                dispatcher,
                GRAPHENE_MAX_NESTED_OBJECTS,
            )),
            forward_header: self.forward_header.clone(),
        };
        connection.set_nonblocking(true)?;
        Ok(Some(connection))
    }

    /// Answer a plain HTTP JSON-RPC request, the C++
    /// `websocket_api_connection::on_http_handler`.
    fn handle_http_request(
        &self,
        mut stream: Stream,
        request: HandshakeRequest,
    ) -> io::Result<()> {
        let length = match request.get_header("Content-Length") {
            Some(text) => text.trim().parse::<usize>().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length")
            })?,
            None => 0,
        };
        if length >= 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP request body is too large",
            ));
        }
        let mut body = vec![0u8; length];
        if length > 0 {
            stream.read_exact(&mut body)?;
        }
        let text = String::from_utf8_lossy(&body).into_owned();
        let authorization = request.get_header("Authorization").map(str::to_string);
        let dispatcher = ApiDispatcher::new(&self.app, authorization.as_deref())
            .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error.to_string()))?;
        let mut api = WebSocketApiConnection::new(ApiConnection::with_max_depth(
            dispatcher,
            GRAPHENE_MAX_NESTED_OBJECTS,
        ));
        let response = api.on_message(&text);
        let reply = response_to_http_reply(&response);
        let body = reply.body_as_string.as_bytes();
        let reason = match reply.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            400 => "Bad Request",
            401 => "Not Authorized",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "OK",
        };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reply.status,
            reason,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        if !body.is_empty() {
            stream.write_all(body)?;
        }
        stream.flush()?;
        let _ = stream.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
}

/// `application_impl::reset_websocket_server`.
pub fn reset_websocket_server(
    app: &Application,
    options: &OptionsMap,
) -> Result<Option<RpcServer>, NodeWitnessError> {
    if options.count("rpc-endpoint") == 0 {
        return Ok(None);
    }
    let endpoint_text = options
        .value("rpc-endpoint")
        .unwrap_or(DEFAULT_RPC_ENDPOINT)
        .to_string();
    let forward_header = options
        .value("proxy-forwarded-for-header")
        .map(str::to_string);
    let endpoint = Endpoint::from_string(&endpoint_text)?;
    let server = RpcServer::listen(app, endpoint, forward_header)?;
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "Configured websocket rpc to listen on ${ip}",
        ("ip", endpoint_text)
    );
    Ok(Some(server))
}

/// `application_impl::reset_websocket_tls_server`.
pub fn reset_websocket_tls_server(
    app: &Application,
    options: &OptionsMap,
) -> Result<Option<RpcServer>, NodeWitnessError> {
    if options.count("rpc-tls-endpoint") == 0 {
        return Ok(None);
    }
    if options.count("server-pem") == 0 {
        fc_base::fc_wlog!(
            fc_base::log::logger::Logger::get("default"),
            "Please specify a server-pem to use rpc-tls-endpoint"
        );
        return Ok(None);
    }
    let endpoint_text = options
        .value("rpc-tls-endpoint")
        .unwrap_or(DEFAULT_RPC_TLS_ENDPOINT)
        .to_string();
    let forward_header = options
        .value("proxy-forwarded-for-header")
        .map(str::to_string);
    let server_pem = options
        .value("server-pem")
        .unwrap_or("server.pem")
        .to_string();
    let password = options
        .value("server-pem-password")
        .unwrap_or("")
        .to_string();
    let acceptor = TlsAcceptor::new(&server_pem, &password)?;
    let endpoint = Endpoint::from_string(&endpoint_text)?;
    let server = RpcServer::listen_tls(app, endpoint, forward_header, acceptor)?;
    fc_base::fc_ilog!(
        fc_base::log::logger::Logger::get("default"),
        "Configured websocket TLS rpc to listen on ${ip}",
        ("ip", endpoint_text)
    );
    Ok(Some(server))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use app_core::config_util::load_configuration_options;
    use util_misc::program_options::OptionsDescription;

    /// `fc::variant`'s C++ `operator==` returns false for two nulls (and two
    /// bools), so compare through the derived `Debug` form instead.
    fn check(actual: &Variant, expected: &Variant) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "node-witness-rpc-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn initialized_app(name: &str) -> (Application, PathBuf) {
        let dir = temp_dir(name);
        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();
        (app, dir)
    }

    fn grant_all_apis(app: &Application) {
        let mut access = app_core::application::ApiAccessInfo::with_credentials("*", "*");
        for api in [
            "database_api",
            "block_api",
            "network_broadcast_api",
            "history_api",
            "asset_api",
            "crypto_api",
            "orders_api",
            "network_node_api",
            "custom_operations_api",
            "debug_api",
        ] {
            access.allowed_apis.insert(api.to_string());
        }
        app.set_api_access_info("*", access);
    }

    #[test]
    fn api_errors_map_to_existing_rpc_codes() {
        use platform_net::rpc::state::ASSERT_EXCEPTION_CODE;

        let assert_error = api_error(ApiError::assert("bad state"));
        assert!(matches!(assert_error, RpcError::Assert(_)));
        assert_eq!(assert_error.code(), ASSERT_EXCEPTION_CODE);

        let variant_error = api_error(ApiError::Variant(fc_base::variant::VariantError::BadCast {
            from: fc_base::variant::VariantType::String,
            to: "uint32",
        }));
        assert!(matches!(variant_error, RpcError::Variant(_)));
        assert_eq!(variant_error.code(), -32602);

        let object_id_error = api_error(ApiError::ObjectId(
            protocol::types::object_id::ObjectIdError::InvalidNumber,
        ));
        assert_eq!(object_id_error.code(), -32602);

        let not_implemented = api_error(ApiError::NotImplemented("x"));
        assert_eq!(not_implemented.code(), -32601);
    }

    #[test]
    fn bad_parameter_types_return_invalid_params() {
        let (app, _dir) = initialized_app("bad-params");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        let error = dispatcher
            .call(
                API_SET_DATABASE,
                "set_subscribe_callback",
                &[Variant::String("x".to_string()), Variant::Bool(true)],
            )
            .unwrap_err();
        assert_eq!(error.code(), -32602, "unexpected error: {error}");
        let error = dispatcher
            .call(API_SET_DATABASE, "get_accounts", &[Variant::Uint64(1)])
            .unwrap_err();
        assert_eq!(error.code(), -32602, "unexpected error: {error}");
    }

    #[test]
    fn the_login_methods_dispatch() {
        let (app, _dir) = initialized_app("dispatch");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();

        // The C++ login with two empty strings checks the wildcard entry.
        check(
            &dispatcher.call(API_SET_LOGIN, "login", &[]).unwrap(),
            &Variant::Uint64(1),
        );
        let logged_in = dispatcher
            .call(
                API_SET_LOGIN,
                "login",
                &[Variant::String(String::new()), Variant::String(String::new())],
            )
            .unwrap();
        check(&logged_in, &Variant::Bool(true));
        let sets = dispatcher
            .call(API_SET_LOGIN, "get_available_api_sets", &[])
            .unwrap();
        let sets = sets.get_array().unwrap();
        assert!(sets.contains(&Variant::String("database_api".to_string())));

        // get_info is the node info string (empty by default).
        check(
            &dispatcher.call(API_SET_LOGIN, "get_info", &[]).unwrap(),
            &Variant::String(String::new()),
        );
        // get_config needs a login and returns the application options.
        assert!(dispatcher.call(API_SET_LOGIN, "get_config", &[]).unwrap().is_object());
        check(
            &dispatcher.call(API_SET_LOGIN, "logout", &[]).unwrap(),
            &Variant::Bool(false),
        );
        assert!(matches!(
            dispatcher.call(API_SET_LOGIN, "get_config", &[]),
            Err(RpcError::Assert(_))
        ));
    }

    #[test]
    fn the_api_access_file_controls_login() {
        let dir = temp_dir("api-access");
        let access_path = dir.join("api-access.json");
        std::fs::write(
            &access_path,
            r#"{"permission_map":{"alice":{"password_hash_b64":"*","password_salt_b64":"*","allowed_apis":["database_api","history_api"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("config.ini"),
            format!("api-access = {}\n", access_path.display()),
        )
        .unwrap();

        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        load_configuration_options(&dir, &cfg, &mut options).unwrap();
        app.initialize(&dir, options).unwrap();

        // `Basic YWxpY2U6cGFzcw==` is "alice:pass".
        let mut dispatcher =
            ApiDispatcher::new(&app, Some("Basic YWxpY2U6cGFzcw==")).unwrap();
        let sets = dispatcher
            .call(API_SET_LOGIN, "get_available_api_sets", &[])
            .unwrap();
        let sets = sets.get_array().unwrap();
        assert_eq!(sets.len(), 2);
        assert!(sets.contains(&Variant::String("database_api".to_string())));
        assert!(sets.contains(&Variant::String("history_api".to_string())));

        // No wildcard entry in the file: other users get nothing.
        // `Basic Ym9iOnBhc3M=` is "bob:pass".
        let mut other = ApiDispatcher::new(&app, Some("Basic Ym9iOnBhc3M=")).unwrap();
        let sets = other
            .call(API_SET_LOGIN, "get_available_api_sets", &[])
            .unwrap();
        assert!(sets.get_array().unwrap().is_empty());
    }

    #[test]
    fn api_set_boundaries_are_reported() {
        let (app, _dir) = initialized_app("boundaries");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        // API set 0 is the database API: a real method answers.
        assert_eq!(
            dispatcher.call(API_SET_DATABASE, "get_account_count", &[]).unwrap(),
            Variant::Uint64(0)
        );
        // A missing argument is an error, not a panic.
        assert!(dispatcher.call(API_SET_DATABASE, "get_accounts", &[]).is_err());
        // The login method that returns the database API gives its set id.
        assert_eq!(
            dispatcher.call(API_SET_LOGIN, "database", &[]).unwrap(),
            Variant::Int64(0)
        );
        assert!(matches!(
            dispatcher.call(7, "x", &[]),
            Err(RpcError::Assert(_))
        ));
        assert!(matches!(
            dispatcher.call(API_SET_LOGIN, "nope", &[]),
            Err(RpcError::MethodNotFound(_))
        ));
    }

    #[test]
    fn subscription_callbacks_queue_notices() {
        use chain_core::prelude::ObjectIdType;

        let (app, _dir) = initialized_app("notices");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        dispatcher
            .call(
                API_SET_DATABASE,
                "set_subscribe_callback",
                &[Variant::Uint64(3), Variant::Bool(false)],
            )
            .unwrap();

        // The database API stored the callback; fire it through the
        // subscription path the chain would use.
        let api = dispatcher
            .sets()
            .iter()
            .find_map(|(_, set)| match set {
                ApiSet::Database(api) => Some(api.clone()),
                _ => None,
            })
            .unwrap();
        let id = ObjectIdType::new(1, 2, 0).unwrap();
        api.handle_object_changed(true, false, &[id], &Default::default(), |_| None)
            .unwrap();

        let notices = dispatcher.take_notices();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, 3);
        assert_eq!(notices[0].1.len(), 1);
    }

    #[test]
    fn the_custom_operations_set_is_registered_when_its_plugin_is_enabled() {
        use app_core::plugin::AbstractPlugin;
        use plugin_custom_operations::custom_operations_plugin::CustomOperationsPlugin;

        let (app, _dir) = initialized_app("custom-set");
        app.add_available_plugin(Box::new(CustomOperationsPlugin::new(&app)));
        app.enable_plugin("custom_operations").unwrap();
        app.with_plugin_as::<CustomOperationsPlugin, _>("custom_operations", |plugin| {
            plugin.plugin_initialize(&OptionsMap::new())
        })
        .unwrap()
        .unwrap();

        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        let set_id = match dispatcher.call(API_SET_LOGIN, "custom_operations", &[]).unwrap() {
            Variant::Int64(id) => id as u32,
            other => panic!("expected a set id, got {other:?}"),
        };
        // The storage query runs over the empty database.
        let reply = dispatcher.call(set_id, "get_storage_info", &[]).unwrap();
        assert!(matches!(reply, Variant::Array(items) if items.is_empty()));
    }

    #[test]
    fn the_debug_set_is_registered_when_its_plugin_is_enabled() {
        use app_core::plugin::{AbstractPlugin, ApplicationHandle};
        use plugin_debug_witness::debug_witness::DebugWitnessPlugin;

        let (app, dir) = initialized_app("debug-set");
        app.add_available_plugin(Box::new(DebugWitnessPlugin::new(ApplicationHandle::new(&app))));
        app.enable_plugin("debug_witness").unwrap();
        app.with_plugin_as::<DebugWitnessPlugin, _>("debug_witness", |plugin| {
            plugin.plugin_initialize(&OptionsMap::new())
        })
        .unwrap()
        .unwrap();
        // The default access policy does not grant debug_api.
        let mut access = app_core::application::ApiAccessInfo::with_credentials("*", "*");
        access.allowed_apis.insert("debug_api".to_string());
        app.set_api_access_info("*", access);

        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        let set_id = match dispatcher.call(API_SET_LOGIN, "debug", &[]).unwrap() {
            Variant::Int64(id) => id as u32,
            other => panic!("expected a set id, got {other:?}"),
        };
        // Start a JSON object stream and flush it: the file is created.
        let path = dir.join("debug-stream.json");
        dispatcher
            .call(
                set_id,
                "debug_stream_json_objects",
                &[Variant::String(path.to_string_lossy().to_string())],
            )
            .unwrap();
        dispatcher
            .call(set_id, "debug_stream_json_objects_flush", &[])
            .unwrap();
        assert!(path.exists());
    }

    #[test]
    fn the_grouped_orders_set_replaces_the_stub_when_its_plugin_is_enabled() {
        use app_core::plugin::AbstractPlugin;
        use plugin_grouped_orders::plugin::GroupedOrdersPlugin;

        let (app, _dir) = initialized_app("grouped-set");
        app.add_available_plugin(Box::new(GroupedOrdersPlugin::new(&app)));
        app.enable_plugin("grouped_orders").unwrap();
        app.with_plugin_as::<GroupedOrdersPlugin, _>("grouped_orders", |plugin| {
            plugin.plugin_initialize(&OptionsMap::new())
        })
        .unwrap()
        .unwrap();

        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        // Orders is registered lazily; with the plugin enabled the stub is
        // replaced by the grouped-orders implementation.
        let set_id = match dispatcher.call(API_SET_LOGIN, "orders", &[]).unwrap() {
            Variant::Int64(id) => id as u32,
            other => panic!("expected a set id, got {other:?}"),
        };
        let reply = dispatcher.call(set_id, "get_tracked_groups", &[]).unwrap();
        let Variant::Array(items) = reply else {
            panic!("expected an array, got {reply:?}");
        };
        let groups: Vec<u64> = items
            .iter()
            .map(|item| item.as_uint64().unwrap())
            .collect();
        assert_eq!(groups, vec![10, 100]);
    }

    #[test]
    fn the_callback_broadcast_converts_the_callback_id() {
        let (app, _dir) = initialized_app("broadcast-callback");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        let set_id = match dispatcher
            .call(API_SET_LOGIN, "network_broadcast", &[])
            .unwrap()
        {
            Variant::Int64(id) => id as u32,
            other => panic!("expected a set id, got {other:?}"),
        };
        let encoded = SignedTransaction::default()
            .to_variant(GRAPHENE_MAX_NESTED_OBJECTS)
            .unwrap();

        // The callback id and the transaction reach the API, which has no
        // P2P node to broadcast on.
        let error = dispatcher
            .call(
                set_id,
                "broadcast_transaction_with_callback",
                &[Variant::Uint64(3), encoded.clone()],
            )
            .unwrap_err();
        let text = format!("{error:?}");
        assert!(
            matches!(&error, RpcError::Assert(message) if message.contains("Not connected to P2P network")),
            "{text}"
        );

        // The callback id must be an integer.
        assert!(matches!(
            dispatcher.call(
                set_id,
                "broadcast_transaction_with_callback",
                &[Variant::String("x".to_string()), encoded],
            ),
            Err(RpcError::InvalidParams(_))
        ));
    }

    #[test]
    fn the_block_api_set_is_registered() {
        let (app, _dir) = initialized_app("block-set");
        grant_all_apis(&app);
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        // The login method returns the set id of the block API.
        assert_eq!(
            dispatcher.call(API_SET_LOGIN, "block", &[]).unwrap(),
            Variant::Int64(2)
        );
        // And the set answers its method: a fresh database has no block 1.
        // (Null != Null in the variant model, so compare the printed form.)
        let reply = dispatcher
            .call(2, "get_blocks", &[Variant::Uint64(1), Variant::Uint64(1)])
            .unwrap();
        assert_eq!(format!("{reply:?}"), "Array([Null])");
        assert!(dispatcher.call(2, "nope", &[]).is_err());
    }

    #[test]
    fn the_history_api_set_is_registered() {
        let (app, _dir) = initialized_app("history-set");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        assert_eq!(
            dispatcher.call(API_SET_LOGIN, "history", &[]).unwrap(),
            Variant::Int64(2)
        );
        let reply = dispatcher
            .call(
                2,
                "get_account_history",
                &[
                    Variant::String("1.2.0".to_string()),
                    Variant::String("1.11.0".to_string()),
                    Variant::Uint64(10),
                    Variant::String("1.11.0".to_string()),
                ],
            )
            .unwrap();
        assert_eq!(format!("{reply:?}"), "Array([])");
        assert!(dispatcher.call(2, "nope", &[]).is_err());
    }

    #[test]
    fn the_asset_api_set_is_registered() {
        let (app, _dir) = initialized_app("asset-set");
        grant_all_apis(&app);
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        assert_eq!(
            dispatcher.call(API_SET_LOGIN, "asset", &[]).unwrap(),
            Variant::Int64(2)
        );
        // No balances in a fresh database, so no holders.
        let holders = dispatcher.call(2, "get_all_asset_holders", &[]).unwrap();
        assert_eq!(format!("{holders:?}"), "Array([])");
        // An asset that does not exist is an error, not a panic.
        assert!(dispatcher
            .call(2, "get_asset_holders_count", &[Variant::String("1.3.0".to_string())])
            .is_err());
        assert!(dispatcher.call(2, "nope", &[]).is_err());
    }

    #[test]
    fn the_crypto_api_set_is_registered() {
        let (app, _dir) = initialized_app("crypto-set");
        grant_all_apis(&app);
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        assert_eq!(
            dispatcher.call(API_SET_LOGIN, "crypto", &[]).unwrap(),
            Variant::Int64(2)
        );
        let blind = Variant::Array(vec![Variant::Uint64(1); 32]);
        let reply = dispatcher
            .call(2, "blind", &[blind, Variant::Uint64(100)])
            .unwrap();
        assert!(matches!(reply, Variant::String(_) | Variant::Array(_)), "{reply:?}");
        assert!(dispatcher.call(2, "nope", &[]).is_err());
    }

    #[test]
    fn the_orders_api_set_is_registered() {
        let (app, _dir) = initialized_app("orders-set");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        assert_eq!(
            dispatcher.call(API_SET_LOGIN, "orders", &[]).unwrap(),
            Variant::Int64(2)
        );
        // The grouped orders plugin is not enabled: an assert, not a missing method.
        assert!(dispatcher.call(2, "get_tracked_groups", &[]).is_err());
        assert!(dispatcher.call(2, "nope", &[]).is_err());
    }

    #[test]
    fn the_default_access_policy_matches_the_cpp() {
        let (app, _dir) = initialized_app("default-access");
        let mut dispatcher = ApiDispatcher::new(&app, None).unwrap();
        // The C++ wildcard default grants database, network_broadcast,
        // history, orders and custom_operations; block, asset, crypto and
        // network_node require explicit access.
        for method in ["block", "asset", "crypto", "network_node"] {
            assert!(
                dispatcher.call(API_SET_LOGIN, method, &[]).is_err(),
                "{method} should be denied by default"
            );
        }
        let history = dispatcher.call(API_SET_LOGIN, "history", &[]).unwrap();
        assert_eq!(history, Variant::Int64(2));
        let orders = dispatcher.call(API_SET_LOGIN, "orders", &[]).unwrap();
        // Lazy registration allocates a new id for every login.*() call, as
        // fc::api_connection::register_api does.
        assert_eq!(orders, Variant::Int64(3));
        // Newly granted permissions take effect after logging in again:
        // login.crypto() checks access on every call.
        grant_all_apis(&app);
        dispatcher
            .call(
                API_SET_LOGIN,
                "login",
                &[Variant::String(String::new()), Variant::String(String::new())],
            )
            .unwrap();
        assert!(dispatcher.call(API_SET_LOGIN, "crypto", &[]).is_ok());
    }

    #[test]
    fn the_api_set_ids_are_the_cpp_ones() {
        // "API set ID 0. Note: changing it may break client applications".
        assert_eq!(API_SET_DATABASE, 0);
        // "API set ID 1."
        assert_eq!(API_SET_LOGIN, 1);
    }

    #[test]
    fn the_connection_state_has_the_cpp_methods() {
        let (app, _dir) = initialized_app("state");
        let dispatcher = ApiDispatcher::new(&app, None).unwrap();
        let state = connection_state(dispatcher);
        assert_eq!(
            state.method_names(),
            vec!["call".to_string(), "callback".to_string(), "notice".to_string()]
        );
        assert!(state.has_unhandled());
    }

    #[test]
    fn the_call_method_dispatches_the_api_sets() {
        let (app, _dir) = initialized_app("call");
        let dispatcher = ApiDispatcher::new(&app, None).unwrap();
        let mut state = connection_state(dispatcher);

        let reply = state
            .local_call(
                "call",
                &[
                    Variant::Uint64(1),
                    Variant::String("login".to_string()),
                    Variant::Array(Vec::new()),
                ],
            )
            .unwrap();
        check(&reply, &Variant::Uint64(1));

        // The network broadcast API is registered lazily as the next free
        // set id (the default wildcard access grants it), and its methods
        // dispatch through it.
        let reply = state
            .local_call(
                "call",
                &[
                    Variant::Uint64(1),
                    Variant::String("network_broadcast".to_string()),
                    Variant::Array(Vec::new()),
                ],
            )
            .unwrap();
        check(&reply, &Variant::Int64(2));
        assert!(state
            .local_call(
                "call",
                &[
                    Variant::Uint64(2),
                    Variant::String("no_such_method".to_string()),
                    Variant::Array(Vec::new()),
                ],
            )
            .is_err());

        // The C++ FC_ASSERT on the argument shape.
        assert!(matches!(state.local_call("call", &[]), Err(RpcError::Assert(_))));

        // Top-level methods fall through to API set 0, the database API.
        let reply = state.local_call("get_account_count", &[]).unwrap();
        check(&reply, &Variant::Uint64(0));
        assert!(state.local_call("no_such_method", &[]).is_err());

        // No callbacks are registered in the port.
        assert!(matches!(
            state.local_call(
                "notice",
                &[Variant::Uint64(0), Variant::Array(Vec::new())]
            ),
            Err(RpcError::Assert(_))
        ));
    }

    #[test]
    fn the_server_binds_and_round_trips_a_websocket_request() {
        use std::time::{Duration, Instant};

        let (app, _dir) = initialized_app("server");
        let mut server = RpcServer::listen(
            &app,
            Endpoint::from_string("127.0.0.1:0").unwrap(),
            Some(DEFAULT_PROXY_FORWARDED_FOR_HEADER.to_string()),
        )
        .unwrap();
        let endpoint = server.local_endpoint().unwrap();
        assert_ne!(endpoint.port(), 0);

        let client = std::thread::spawn(move || {
            use platform_net::http::Header;
            let headers = vec![Header::new(DEFAULT_PROXY_FORWARDED_FOR_HEADER, "10.9.8.7:6")];
            let mut websocket = WebSocket::connect_with_headers(
                &format!("ws://127.0.0.1:{}/", endpoint.port()),
                &[],
                &headers,
            )
            .unwrap();
            websocket
                .send_text(r#"{"id":1,"method":"call","params":[1,"login",["",""]]}"#)
                .unwrap();
            match websocket.recv().unwrap() {
                Message::Text(text) => text,
                other => panic!("expected a text message, got {other:?}"),
            }
        });

        let mut connection = loop {
            match server.accept_once().unwrap() {
                Some(connection) => break connection,
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        assert_eq!(
            connection.remote_endpoint_string().unwrap(),
            "10.9.8.7:6".to_string()
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match connection.serve_once().unwrap() {
                ConnectionState::Handled => break,
                ConnectionState::Idle => {
                    assert!(Instant::now() < deadline, "no request arrived");
                    std::thread::sleep(Duration::from_millis(1));
                }
                ConnectionState::Closed => panic!("connection closed before the reply"),
            }
        }

        let reply = client.join().unwrap();
        let value = json::from_string(&reply).unwrap();
        let object = value.get_object().unwrap();
        check(object.get("id").unwrap(), &Variant::Uint64(1));
        check(object.get("result").unwrap(), &Variant::Bool(true));
    }

    #[test]
    fn the_server_answers_plain_http_json_rpc() {
        use platform_net::http::{Connection, Headers};

        let (app, _dir) = initialized_app("plain-http");
        let server = RpcServer::listen(
            &app,
            Endpoint::from_string("127.0.0.1:0").unwrap(),
            None,
        )
        .unwrap();
        let port = server.local_endpoint().unwrap().port();
        let (connected_sender, connected_receiver) = std::sync::mpsc::channel();
        let client = std::thread::spawn(move || {
            let mut connection = Connection::new();
            connection
                .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
                .unwrap();
            connected_sender.send(()).unwrap();
            let body = r#"{"id":7,"method":"get_account_count","params":[]}"#;
            let reply = connection
                .request("POST", "/", body, &Headers::new())
                .unwrap();
            reply.body
        });
        let mut server = server;
        // Wait until the connection is queued, then let `accept_once` consume
        // the plain HTTP request and answer it.
        connected_receiver.recv().unwrap();
        assert!(server.accept_once().unwrap().is_none());
        let body = client.join().unwrap();
        let text = String::from_utf8(body).unwrap();
        let value = json::from_string(&text).unwrap();
        let object = value.get_object().unwrap();
        check(object.get("id").unwrap(), &Variant::Uint64(7));
        check(object.get("result").unwrap(), &Variant::Uint64(0));
        assert!(object.get("error").is_none());
    }

    #[test]
    fn a_websocket_remote_runs_against_the_node_rpc_server() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        use wallet_api::remote::RemoteNode;
        use wallet_api::websocket::WebsocketRemote;

        let (app, _dir) = initialized_app("wallet-remote");
        app.with_chain_database_mut(|db| {
            db.create::<chain_core::account::AccountObject, _>(|account| {
                account.name = "alice".to_string();
            })
        })
        .unwrap()
        .unwrap();
        let server = RpcServer::listen(
            &app,
            Endpoint::from_string("127.0.0.1:0").unwrap(),
            None,
        )
        .unwrap();
        let port = server.local_endpoint().unwrap().port();
        let (sender, receiver) = mpsc::channel();
        let client = std::thread::spawn(move || {
            let remote =
                WebsocketRemote::connect(&format!("ws://127.0.0.1:{port}"), "", "").unwrap();
            let account_count = remote.get_account_count().unwrap();
            let accounts = remote.lookup_accounts("", 10).unwrap();
            sender.send((account_count, accounts)).unwrap();
        });

        let mut server = server;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut connection = loop {
            if let Some(connection) = server.accept_once().unwrap() {
                break connection;
            }
            assert!(Instant::now() < deadline, "the client did not connect");
            std::thread::sleep(Duration::from_millis(1));
        };
        let (account_count, account_listing) = loop {
            if let Ok(result) = receiver.try_recv() {
                break result;
            }
            match connection.serve_once().unwrap() {
                ConnectionState::Handled | ConnectionState::Idle => {}
                ConnectionState::Closed => {
                    return client.join().map(|_| ()).unwrap();
                }
            }
            assert!(Instant::now() < deadline, "the client did not finish");
            std::thread::sleep(Duration::from_millis(1));
        };
        client.join().unwrap();
        assert_eq!(account_count, 1);
        assert_eq!(account_listing.len(), 1);
        assert_eq!(account_listing[0].0, "alice");
        assert!(account_listing[0].1.starts_with("1.2."));
    }

    #[test]
    fn serving_rpc_endpoints_from_the_options() {
        let (app, _dir) = initialized_app("reset");
        let mut description = OptionsDescription::new("test")
            .add_option(
                util_misc::program_options::OptionSpec::value("rpc-endpoint")
                    .implicit_value(DEFAULT_RPC_ENDPOINT),
            )
            .add_option(
                util_misc::program_options::OptionSpec::value("proxy-forwarded-for-header")
                    .implicit_value(DEFAULT_PROXY_FORWARDED_FOR_HEADER),
            )
            .add_option(util_misc::program_options::OptionSpec::value("rpc-tls-endpoint"))
            .add_option(util_misc::program_options::OptionSpec::value("server-pem"));
        let argv: Vec<String> = ["witness_node", "--rpc-endpoint=127.0.0.1:0"]
            .iter()
            .map(|arg| arg.to_string())
            .collect();
        let mut options = OptionsMap::with_command_line(
            util_misc::program_options::parse_command_line(&argv, &description).unwrap(),
        );
        // The implicit value is used when the option is given alone.
        let _ = &mut description;

        let mut server = reset_websocket_server(&app, &options).unwrap().unwrap();
        assert_ne!(server.local_endpoint().unwrap().port(), 0);
        server.close();
        assert!(reset_websocket_tls_server(&app, &options).unwrap().is_none());

        // Without rpc-endpoint nothing is started.
        options = OptionsMap::new();
        assert!(reset_websocket_server(&app, &options).unwrap().is_none());
    }
}
