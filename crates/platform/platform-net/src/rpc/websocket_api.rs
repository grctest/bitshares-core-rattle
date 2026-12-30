//! Port of `libraries/fc/include/fc/rpc/websocket_api.hpp` and
//! `libraries/fc/src/rpc/websocket_api.cpp`.
//!
//! | C++ | Here |
//! |---|---|
//! | `websocket_api_connection(c, max_depth)` | [`WebSocketApiConnection::new`] |
//! | the `call`/`notice`/`callback` methods it registers | [`connection_state`] |
//! | `on_unhandled` | [`connection_state`] |
//! | `on_message` | [`on_message`], [`WebSocketApiConnection::on_message`] |
//! | `on_request` | [`on_request`] |
//! | `on_response` | [`WebSocketApiConnection::on_response`], [`RpcState::handle_reply`](super::state::RpcState::handle_reply) |
//! | `send_call`, `send_callback`, `send_notice` | [`WebSocketApiConnection`] |
//! | the websocket and HTTP handlers | [`handle_websocket_text`], [`response_to_http_reply`] |
//!
//! ## Deliberate differences
//!
//! - **Replies are validated but not resolved in [`on_message`].** The C++
//!   `on_message` hands a reply to `on_response`, which asserts that its id is
//!   one of the connection's outstanding calls. A witness node makes no
//!   outgoing calls, and the ported server accepts an unsolicited reply
//!   silently, so `on_message` keeps that behavior. A client driver calls
//!   [`WebSocketApiConnection::on_response`] itself after reading a reply.
//! - **`send_call`/`send_callback` don't block.** The C++ waits on an
//!   `fc::promise`; [`WebSocketApiConnection::send_call`] sends the framed
//!   request and returns the reply if the driver already fed it through
//!   `on_response`, or `RpcError::Pending` otherwise (see
//!   [`super::state`]).
//! - **Plain HTTP is accepted one layer down.** [`WebSocket::accept`] rejects
//!   non-Upgrade requests; `crate::websocket::accept_or_http` (and the TLS
//!   variant) parses an HTTP request into a [`HandshakeRequest`], and
//!   [`response_to_http_reply`] ports the C++ status and body mapping.
//! - **The exception variant in `error_object::data`** is the exception's
//!   variant in C++; here it is the error's text.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use fc_base::variant::Variant;
use fc_io::json;

use crate::http;
use crate::websocket::WebSocket;

use super::api_connection::{ApiConnection, ApiSetDispatcher, API_SET_DATABASE, API_SET_LOGIN};
use super::state::{ErrorObject, Request, Response, RpcError, RpcState, JSON_RPC_VERSION};

/// The `-32600` reply with no id.
fn invalid_request(message: &str) -> Response {
    Response::error(
        None,
        ErrorObject::new(-32600, message),
        Some(JSON_RPC_VERSION.to_string()),
    )
}

/// `websocket_api_connection::on_message`: validate the envelope and dispatch.
pub fn on_message(state: &mut RpcState, message: &str) -> Response {
    let value = match json::from_string(message) {
        Ok(value) => value,
        Err(error) => {
            return Response::error(
                None,
                ErrorObject::with_data(
                    -32700,
                    "Invalid JSON message",
                    Variant::String(error.to_string()),
                ),
                Some(JSON_RPC_VERSION.to_string()),
            )
        }
    };

    if value.is_array() {
        return invalid_request("Batch requests not supported");
    }
    if !value.is_object() {
        return invalid_request("Invalid JSON request");
    }
    let object = match value.get_object() {
        Ok(object) => object,
        Err(_) => return invalid_request("Invalid JSON request"),
    };

    if let Some(id) = object.get("id") {
        if !id.is_string() && !id.is_numeric() && !id.is_null() {
            return invalid_request("Invalid id");
        }
    }

    if let Some(method) = object.get("method") {
        match method.get_string() {
            Ok(text) if !text.is_empty() => {}
            _ => return invalid_request("Missing or invalid method"),
        }
    }

    if let Some(version) = object.get("jsonrpc") {
        if !version.is_string() || version.get_string().unwrap_or_default() != JSON_RPC_VERSION {
            return invalid_request("Unsupported JSON-RPC version");
        }
    }

    if object.contains("method") {
        if let Some(params) = object.get("params") {
            if params.is_object() {
                return Response::error(
                    None,
                    ErrorObject::new(-32602, "Named parameters not supported"),
                    Some(JSON_RPC_VERSION.to_string()),
                );
            }
            if !params.is_array() {
                return invalid_request("Invalid parameters");
            }
        }
        return on_request(state, &value);
    }

    if object.contains("result") || object.contains("error") {
        // The C++ requires an id, and a null id only with a jsonrpc version.
        let valid_id = match object.get("id") {
            Some(id) => !id.is_null() || object.contains("jsonrpc"),
            None => false,
        };
        if !valid_id {
            return invalid_request("Missing or invalid id");
        }
        // See the module docs: a server makes no outgoing calls, so the reply
        // is accepted and ignored here instead of resolving a promise.
        return Response::empty();
    }

    invalid_request("Missing method or result or error")
}

/// `websocket_api_connection::on_request`.
pub fn on_request(state: &mut RpcState, value: &Variant) -> Response {
    let request = match Request::from_variant(value) {
        Ok(request) => request,
        Err(_) => return invalid_request("Invalid JSON request"),
    };
    let id = request.id.clone();
    let jsonrpc = request.jsonrpc.clone();

    // Null id is valid in JSON-RPC 2.0 but means "no id" in 1.0.
    let has_id = id
        .as_ref()
        .map(|id| jsonrpc.is_some() || !id.is_null())
        .unwrap_or(false);

    match state.local_call(&request.method, &request.params) {
        Ok(result) => {
            if has_id {
                Response::result(id, result, jsonrpc)
            } else {
                Response::empty()
            }
        }
        Err(RpcError::MethodNotFound(name)) => {
            if has_id {
                Response::error(
                    id,
                    ErrorObject::with_data(
                        -32601,
                        "Method not found",
                        Variant::String(format!("No method with name '{name}'")),
                    ),
                    jsonrpc,
                )
            } else {
                Response::empty()
            }
        }
        Err(error) => {
            if has_id {
                Response::error(
                    id,
                    ErrorObject::with_data(
                        error.code(),
                        format!("Execution error: {error}"),
                        Variant::String(error.to_string()),
                    ),
                    jsonrpc,
                )
            } else {
                Response::empty()
            }
        }
    }
}

/// The methods `websocket_api_connection` registers on a fresh state.
///
/// `call` dispatches `[api_id, method, params]`, where a string `api_id` is
/// the deprecated form that calls a login API method returning the real id.
/// `notice` and `callback` dispatch `[callback_id, params]`. Anything else
/// goes to API set 0, as the C++ `on_unhandled` does.
pub fn connection_state<D: ApiSetDispatcher + 'static>(
    connection: Rc<RefCell<ApiConnection<D>>>,
) -> RpcState {
    let mut state = RpcState::new();

    let for_call = connection.clone();
    state.add_method("call", move |args| {
        if args.len() != 3 || !args[2].is_array() {
            return Err(RpcError::Assert(
                "call expects three arguments: api id, method name and an array of parameters"
                    .to_string(),
            ));
        }
        let api_set = match &args[0] {
            // The deprecated form: a method of the login API that returns an
            // API set id.
            Variant::String(name) => {
                let result = for_call.borrow_mut().receive_call(API_SET_LOGIN, name, &[])?;
                result.as_uint64().map_err(|_| {
                    RpcError::Assert("the API set id is not an unsigned integer".to_string())
                })? as u32
            }
            other => other.as_uint64().map_err(|_| {
                RpcError::InvalidParams("the API set id must be a number".to_string())
            })? as u32,
        };
        let method_name = args[1].get_string().map_err(|_| {
            RpcError::InvalidParams("the method name must be a string".to_string())
        })?;
        let params = args[2]
            .get_array()
            .map_err(|_| RpcError::InvalidParams("the parameters must be an array".to_string()))?;
        for_call.borrow_mut().receive_call(api_set, method_name, params)
    });

    let for_notice = connection.clone();
    state.add_method("notice", move |args| {
        if args.len() != 2 || !args[1].is_array() {
            return Err(RpcError::Assert(
                "notice expects a callback id and an array of parameters".to_string(),
            ));
        }
        let callback_id = args[0].as_uint64().unwrap_or_default();
        let params = args[1]
            .get_array()
            .map_err(|_| RpcError::InvalidParams("the parameters must be an array".to_string()))?;
        for_notice.borrow_mut().receive_notice(callback_id, params)?;
        Ok(Variant::Null)
    });

    let for_callback = connection.clone();
    state.add_method("callback", move |args| {
        if args.len() != 2 || !args[1].is_array() {
            return Err(RpcError::Assert(
                "callback expects a callback id and an array of parameters".to_string(),
            ));
        }
        let callback_id = args[0].as_uint64().unwrap_or_default();
        let params = args[1]
            .get_array()
            .map_err(|_| RpcError::InvalidParams("the parameters must be an array".to_string()))?;
        for_callback.borrow_mut().receive_callback(callback_id, params)
    });

    let for_unhandled = connection;
    state.on_unhandled(move |method_name, args| {
        for_unhandled
            .borrow_mut()
            .receive_call(API_SET_DATABASE, method_name, args)
    });

    state
}

/// The C++ object: an [`RpcState`] wired to an [`ApiConnection`].
pub struct WebSocketApiConnection<D: ApiSetDispatcher> {
    connection: Rc<RefCell<ApiConnection<D>>>,
    state: RpcState,
}

impl<D: ApiSetDispatcher + 'static> WebSocketApiConnection<D> {
    /// `websocket_api_connection(c, max_depth)`: register the methods.
    pub fn new(connection: ApiConnection<D>) -> Self {
        let connection = Rc::new(RefCell::new(connection));
        let state = connection_state(connection.clone());
        WebSocketApiConnection { connection, state }
    }

    /// The method table.
    pub fn state(&self) -> &RpcState {
        &self.state
    }

    /// The method table, mutably.
    pub fn state_mut(&mut self) -> &mut RpcState {
        &mut self.state
    }

    /// The API-set host and its callbacks.
    pub fn api_connection(&self) -> &Rc<RefCell<ApiConnection<D>>> {
        &self.connection
    }

    /// Consume the connection, keeping its method table.
    pub fn into_state(self) -> RpcState {
        self.state
    }

    /// `on_message`.
    pub fn on_message(&mut self, message: &str) -> Response {
        on_message(&mut self.state, message)
    }

    /// `on_request`.
    pub fn on_request(&mut self, value: &Variant) -> Response {
        on_request(&mut self.state, value)
    }

    /// `on_response`: resolve an outstanding remote call.
    pub fn on_response(&mut self, value: &Variant) -> Result<(), RpcError> {
        let response = Response::from_variant(value)?;
        self.state.handle_reply(&response)
    }

    /// Send a request over a websocket.
    fn send_request(
        &mut self,
        websocket: &mut WebSocket,
        request: &Request,
    ) -> Result<(), RpcError> {
        let text = request.encode().map_err(|error| RpcError::Io(error.to_string()))?;
        websocket
            .send_text(&text)
            .map_err(|error| RpcError::Io(error.to_string()))
    }

    /// `send_call(api_id, method_name, args)`: send it and take the reply if
    /// one has arrived.
    pub fn send_call(
        &mut self,
        websocket: &mut WebSocket,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        let request = self.state.start_remote_call(
            "call",
            vec![
                Variant::Uint64(u64::from(api_id)),
                Variant::String(method_name.to_string()),
                Variant::Array(args.to_vec()),
            ],
        );
        self.send_request(websocket, &request)?;
        self.state
            .wait_for_response(request.id.as_ref().unwrap_or(&Variant::Null))
    }

    /// `send_callback(callback_id, args)`.
    pub fn send_callback(
        &mut self,
        websocket: &mut WebSocket,
        callback_id: u64,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        let request = self.state.start_remote_call(
            "callback",
            vec![Variant::Uint64(callback_id), Variant::Array(args.to_vec())],
        );
        self.send_request(websocket, &request)?;
        self.state
            .wait_for_response(request.id.as_ref().unwrap_or(&Variant::Null))
    }

    /// `send_notice(callback_id, args)`: no id, so no reply is awaited.
    pub fn send_notice(
        &mut self,
        websocket: &mut WebSocket,
        callback_id: u64,
        args: &[Variant],
    ) -> Result<(), RpcError> {
        let request = Request::new(
            None,
            "notice",
            vec![Variant::Uint64(callback_id), Variant::Array(args.to_vec())],
        );
        self.send_request(websocket, &request)
    }
}

/// The C++ websocket `on_message_handler`: dispatch a text message and send
/// the reply when there is one.
pub fn handle_websocket_text<D: ApiSetDispatcher + 'static>(
    websocket: &mut WebSocket,
    api: &mut WebSocketApiConnection<D>,
    text: &str,
) -> io::Result<Option<String>> {
    let response = api.on_message(text);
    if response.is_empty() {
        return Ok(None);
    }
    let encoded = response
        .encode()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    websocket.send_text(&encoded)?;
    Ok(Some(encoded))
}

/// The C++ `on_http_handler`'s reply mapping.
pub fn response_to_http_reply(reply: &Response) -> http::Reply {
    let mut result = http::Reply::default();
    if let Some(error) = &reply.error {
        if error.code == -32603 {
            result.status = http::Reply::INTERNAL_SERVER_ERROR;
        } else if error.code <= -32600 {
            result.status = http::Reply::BAD_REQUEST;
        }
    }
    if reply.is_empty() {
        result.status = http::Reply::NO_CONTENT;
    } else if let Ok(body) = reply.encode() {
        result.body_as_string = body;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::net::TcpListener;

    use crate::websocket::Message;

    #[derive(Default)]
    struct TestSets {
        calls: Vec<(u32, String)>,
    }

    impl ApiSetDispatcher for TestSets {
        fn receive_call(
            &mut self,
            api_id: u32,
            method_name: &str,
            _args: &[Variant],
        ) -> Result<Variant, RpcError> {
            self.calls.push((api_id, method_name.to_string()));
            match (api_id, method_name) {
                (API_SET_LOGIN, "login") => Ok(Variant::Uint64(1)),
                (API_SET_DATABASE, "get_accounts") => Ok(Variant::Array(Vec::new())),
                (_, other) => Err(RpcError::MethodNotFound(other.to_string())),
            }
        }
    }

    fn check(actual: &Variant, expected: &Variant) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    fn call(state: &mut RpcState, message: &str) -> Variant {
        on_message(state, message).to_variant()
    }

    fn get<'a>(value: &'a Variant, key: &str) -> &'a Variant {
        value.get_object().unwrap().get(key).unwrap()
    }

    fn echo_state() -> RpcState {
        let mut state = RpcState::new();
        state.add_method("echo", |args| Ok(args.first().cloned().unwrap_or(Variant::Null)));
        state
    }

    fn api_state() -> RpcState {
        connection_state(Rc::new(RefCell::new(ApiConnection::new(TestSets::default()))))
    }

    #[test]
    fn a_registered_method_returns_its_result() {
        let mut state = echo_state();
        let reply = call(&mut state, r#"{"id":7,"method":"echo","params":["hi"]}"#);
        check(get(&reply, "id"), &Variant::Uint64(7));
        check(get(&reply, "result"), &Variant::String("hi".to_string()));
        // Unset optionals are omitted, as fc does.
        assert!(reply.get_object().unwrap().get("jsonrpc").is_none());
        assert!(reply.get_object().unwrap().get("error").is_none());
    }

    #[test]
    fn the_version_is_echoed() {
        let mut state = echo_state();
        let reply = call(&mut state, r#"{"id":1,"jsonrpc":"2.0","method":"echo"}"#);
        check(get(&reply, "jsonrpc"), &Variant::String("2.0".to_string()));
        check(get(&reply, "result"), &Variant::Null);
    }

    #[test]
    fn a_notification_gets_no_reply() {
        let mut state = echo_state();
        let response = on_message(&mut state, r#"{"method":"echo","params":[1]}"#);
        assert!(response.is_empty());
        // A null id without a version is a notification too.
        let response = on_message(&mut state, r#"{"id":null,"method":"echo"}"#);
        assert!(response.is_empty());
        // With a version the null id is a real id.
        let response = on_message(&mut state, r#"{"id":null,"jsonrpc":"2.0","method":"echo"}"#);
        assert!(!response.is_empty());
        assert!(matches!(response.id, Some(Variant::Null)));
    }

    #[test]
    fn invalid_json_is_32700() {
        let reply = call(&mut RpcState::new(), "{oops");
        check(get(&reply, "id"), &Variant::Null);
        check(get(&reply, "jsonrpc"), &Variant::String("2.0".to_string()));
        let error = get(&reply, "error");
        check(get(error, "code"), &Variant::Int64(-32700));
        check(
            get(error, "message"),
            &Variant::String("Invalid JSON message".to_string()),
        );
        assert!(matches!(get(error, "data"), Variant::String(_)));
    }

    #[test]
    fn the_envelope_checks_are_32600() {
        let mut state = RpcState::new();
        for (message, text) in [
            ("[1,2]", "Batch requests not supported"),
            ("42", "Invalid JSON request"),
            (r#"{"id":[],"method":"echo"}"#, "Invalid id"),
            (r#"{"id":1,"method":7}"#, "Missing or invalid method"),
            (r#"{"id":1,"method":""}"#, "Missing or invalid method"),
            (
                r#"{"id":1,"method":"echo","jsonrpc":"1.0"}"#,
                "Unsupported JSON-RPC version",
            ),
            (r#"{"id":1,"method":"echo","params":7}"#, "Invalid parameters"),
            (r#"{"id":1}"#, "Missing method or result or error"),
            (r#"{"result":2}"#, "Missing or invalid id"),
        ] {
            let reply = call(&mut state, message);
            let error = get(&reply, "error");
            check(get(error, "code"), &Variant::Int64(-32600));
            check(get(error, "message"), &Variant::String(text.to_string()));
        }
    }

    #[test]
    fn named_parameters_are_32602() {
        let mut state = echo_state();
        let reply = call(&mut state, r#"{"id":1,"method":"echo","params":{}}"#);
        let error = get(&reply, "error");
        check(get(error, "code"), &Variant::Int64(-32602));
        check(
            get(error, "message"),
            &Variant::String("Named parameters not supported".to_string()),
        );
    }

    #[test]
    fn a_reply_is_accepted_and_ignored() {
        let mut state = RpcState::new();
        assert!(on_message(&mut state, r#"{"id":1,"result":2}"#).is_empty());
        assert!(
            on_message(&mut state, r#"{"id":null,"jsonrpc":"2.0","error":{"code":1}}"#)
                .is_empty()
        );
    }

    #[test]
    fn an_unknown_method_without_unhandled_is_an_assert() {
        let mut state = RpcState::new();
        let reply = call(&mut state, r#"{"id":1,"method":"nope"}"#);
        let error = get(&reply, "error");
        check(get(error, "code"), &Variant::Int64(super::super::state::ASSERT_EXCEPTION_CODE));
        let message = get(error, "message").get_string().unwrap().to_string();
        assert!(message.contains("Unknown Method: nope"));
    }

    #[test]
    fn unhandled_takes_over_unknown_methods() {
        let mut state = RpcState::new();
        state.on_unhandled(|name, args| Ok(Variant::String(format!("{name}:{}", args.len()))));
        assert!(state.has_unhandled());
        let reply = call(&mut state, r#"{"id":1,"method":"other","params":[1,2]}"#);
        check(get(&reply, "result"), &Variant::String("other:2".to_string()));
    }

    #[test]
    fn method_errors_carry_the_code_and_execution_prefix() {
        let mut state = RpcState::new();
        state.add_method("fail", |_| Err(RpcError::MethodNotFound("fail".to_string())));
        state.add_method("bad", |_| Err(RpcError::InvalidParams("bad".to_string())));
        let reply = call(&mut state, r#"{"id":1,"method":"fail"}"#);
        let error = get(&reply, "error");
        check(get(error, "code"), &Variant::Int64(-32601));
        check(
            get(error, "message"),
            &Variant::String("Method not found".to_string()),
        );

        let reply = call(&mut state, r#"{"id":1,"method":"bad"}"#);
        let error = get(&reply, "error");
        check(get(error, "code"), &Variant::Int64(-32602));
        assert!(get(error, "message")
            .get_string()
            .unwrap()
            .starts_with("Execution error: "));
    }

    #[test]
    fn the_connection_registers_the_cpp_methods() {
        let state = api_state();
        assert_eq!(
            state.method_names(),
            vec![
                "call".to_string(),
                "callback".to_string(),
                "notice".to_string()
            ]
        );
        assert!(state.has_unhandled());
    }

    #[test]
    fn call_dispatches_the_api_sets_and_the_deprecated_form() {
        let mut state = api_state();
        check(
            &state
                .local_call(
                    "call",
                    &[
                        Variant::Uint64(1),
                        Variant::String("login".to_string()),
                        Variant::Array(Vec::new()),
                    ],
                )
                .unwrap(),
            &Variant::Uint64(1),
        );
        // A string api id calls the login API for the real id.
        check(
            &state
                .local_call(
                    "call",
                    &[
                        Variant::String("login".to_string()),
                        Variant::String("login".to_string()),
                        Variant::Array(Vec::new()),
                    ],
                )
                .unwrap(),
            &Variant::Uint64(1),
        );
        // An unknown top-level method goes to API set 0.
        check(
            &state.local_call("get_accounts", &[]).unwrap(),
            &Variant::Array(Vec::new()),
        );
        assert!(matches!(
            state.local_call("nope", &[]),
            Err(RpcError::MethodNotFound(_))
        ));
    }

    #[test]
    fn call_argument_errors_keep_the_port_messages() {
        let mut state = api_state();
        assert!(matches!(
            state.local_call("call", &[]),
            Err(RpcError::Assert(_))
        ));
        assert!(matches!(
            state.local_call(
                "call",
                &[
                    Variant::Uint64(1),
                    Variant::String("login".to_string()),
                    Variant::Uint64(7)
                ]
            ),
            Err(RpcError::Assert(_))
        ));
        assert!(matches!(
            state.local_call(
                "call",
                &[
                    Variant::Array(Vec::new()),
                    Variant::String("login".to_string()),
                    Variant::Array(Vec::new())
                ]
            ),
            Err(RpcError::InvalidParams(_))
        ));
        assert!(matches!(
            state.local_call(
                "call",
                &[
                    Variant::Uint64(1),
                    Variant::Uint64(2),
                    Variant::Array(Vec::new())
                ]
            ),
            Err(RpcError::InvalidParams(_))
        ));
    }

    #[test]
    fn notices_and_callbacks_use_the_callback_table() {
        let connection = Rc::new(RefCell::new(ApiConnection::new(TestSets::default())));
        let id = connection
            .borrow_mut()
            .register_callback(|args, depth| Ok(Variant::String(format!("{depth}:{}", args.len()))));
        let mut state = connection_state(connection);

        check(
            &state
                .local_call(
                    "callback",
                    &[Variant::Uint64(id), Variant::Array(vec![Variant::Null])],
                )
                .unwrap(),
            &Variant::String("1:1".to_string()),
        );
        check(
            &state
                .local_call("notice", &[Variant::Uint64(id), Variant::Array(Vec::new())])
                .unwrap(),
            &Variant::Null,
        );
        assert!(matches!(
            state.local_call(
                "notice",
                &[Variant::Uint64(9), Variant::Array(Vec::new())]
            ),
            Err(RpcError::Assert(_))
        ));
        assert!(matches!(
            state.local_call("callback", &[]),
            Err(RpcError::Assert(_))
        ));
    }

    #[test]
    fn the_http_reply_maps_statuses_like_the_cpp() {
        let internal = Response::error(
            Some(Variant::Uint64(1)),
            ErrorObject::new(-32603, "Internal error"),
            Some(JSON_RPC_VERSION.to_string()),
        );
        let reply = response_to_http_reply(&internal);
        assert_eq!(reply.status, http::Reply::INTERNAL_SERVER_ERROR);
        assert!(!reply.body_as_string.is_empty());

        let bad = Response::error(
            None,
            ErrorObject::new(-32601, "Method not found"),
            Some(JSON_RPC_VERSION.to_string()),
        );
        assert_eq!(response_to_http_reply(&bad).status, http::Reply::BAD_REQUEST);

        let assert_error = Response::error(
            Some(Variant::Uint64(1)),
            ErrorObject::new(10, "assert"),
            None,
        );
        let reply = response_to_http_reply(&assert_error);
        assert_eq!(reply.status, http::Reply::OK);
        assert!(!reply.body_as_string.is_empty());

        let empty = response_to_http_reply(&Response::empty());
        assert_eq!(empty.status, http::Reply::NO_CONTENT);
        assert!(empty.body_as_string.is_empty());
    }

    #[test]
    fn a_loopback_websocket_round_trip_dispatches_and_replies() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut websocket = WebSocket::accept(stream).unwrap();
            let mut api = WebSocketApiConnection::new(ApiConnection::new(TestSets::default()));
            match websocket.recv().unwrap() {
                Message::Text(text) => {
                    let sent = handle_websocket_text(&mut websocket, &mut api, &text).unwrap();
                    assert!(sent.is_some());
                    // A notification gets no reply.
                    let sent = handle_websocket_text(
                        &mut websocket,
                        &mut api,
                        r#"{"method":"get_accounts","params":[]}"#,
                    )
                    .unwrap();
                    assert!(sent.is_none());
                }
                other => panic!("expected a text message, got {other:?}"),
            }
        });

        let mut client = WebSocket::connect(&format!("ws://127.0.0.1:{port}/"), &[]).unwrap();
        client
            .send_text(r#"{"id":1,"method":"call","params":[1,"login",[]]}"#)
            .unwrap();
        let reply = match client.recv().unwrap() {
            Message::Text(text) => text,
            other => panic!("expected a text message, got {other:?}"),
        };
        let value = json::from_string(&reply).unwrap();
        let object = value.get_object().unwrap();
        check(object.get("id").unwrap(), &Variant::Uint64(1));
        check(object.get("result").unwrap(), &Variant::Uint64(1));

        client
            .send_text(r#"{"method":"get_accounts","params":[]}"#)
            .unwrap();
        server.join().unwrap();
    }

    #[test]
    fn a_remote_call_is_framed_and_its_reply_resolved() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut websocket = WebSocket::accept(stream).unwrap();
            let text = match websocket.recv().unwrap() {
                Message::Text(text) => text,
                other => panic!("expected text, got {other:?}"),
            };
            let value = json::from_string(&text).unwrap();
            let object = value.get_object().unwrap();
            let id = object.get("id").unwrap().clone();
            check(object.get("method").unwrap(), &Variant::String("call".to_string()));
            assert!(object.get("jsonrpc").is_none());
            let reply = Response::result(
                Some(id),
                Variant::Bool(true),
                Some(JSON_RPC_VERSION.to_string()),
            );
            websocket.send_text(&reply.encode().unwrap()).unwrap();
        });

        let mut client = WebSocket::connect(&format!("ws://127.0.0.1:{port}/"), &[]).unwrap();
        let mut api = WebSocketApiConnection::new(ApiConnection::new(TestSets::default()));
        // The reply has not arrived yet, so the call is pending.
        assert!(matches!(
            api.send_call(&mut client, API_SET_LOGIN, "login", &[]),
            Err(RpcError::Pending(_))
        ));
        let text = match client.recv().unwrap() {
            Message::Text(text) => text,
            other => panic!("expected text, got {other:?}"),
        };
        let value = json::from_string(&text).unwrap();
        api.on_response(&value).unwrap();
        check(
            &api.state_mut().wait_for_response(&Variant::Uint64(1)).unwrap(),
            &Variant::Bool(true),
        );
        server.join().unwrap();
    }

    #[test]
    fn a_notice_is_sent_without_an_id() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut websocket = WebSocket::accept(stream).unwrap();
            match websocket.recv().unwrap() {
                Message::Text(text) => {
                    let value = json::from_string(&text).unwrap();
                    let object = value.get_object().unwrap();
                    check(object.get("id").unwrap(), &Variant::Null);
                    check(
                        object.get("method").unwrap(),
                        &Variant::String("notice".to_string()),
                    );
                }
                other => panic!("expected text, got {other:?}"),
            }
        });

        let mut client = WebSocket::connect(&format!("ws://127.0.0.1:{port}/"), &[]).unwrap();
        let mut api = WebSocketApiConnection::new(ApiConnection::new(TestSets::default()));
        api.send_notice(&mut client, 3, &[Variant::Uint64(9)]).unwrap();
        server.join().unwrap();
    }
}
