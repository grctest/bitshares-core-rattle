//! Port of `libraries/fc/include/fc/rpc/state.hpp` and
//! `libraries/fc/src/rpc/state.cpp`.
//!
//! | C++ | Here |
//! |---|---|
//! | `fc::rpc::request` | [`Request`] |
//! | `fc::rpc::error_object` | [`ErrorObject`] |
//! | `fc::rpc::response` | [`Response`] |
//! | `state::method` | [`Method`] |
//! | `state::add_method`, `remove_method`, `local_call`, `on_unhandled` | [`RpcState`] |
//! | `state::start_remote_call`, `handle_reply`, `wait_for_response`, `close` | [`RpcState`] |
//!
//! ## Deliberate differences
//!
//! - `start_remote_call`/`wait_for_response` park the calling fiber on an
//!   `fc::promise` in C++. The port has no promise: [`RpcState::handle_reply`]
//!   records the answer and [`RpcState::wait_for_response`] returns it, or
//!   [`RpcError::Pending`] when the driver has not read it yet. A driver that
//!   wants the C++ behavior reads messages and calls `handle_reply` until the
//!   answer is there. The port is synchronous and single-threaded, so blocking
//!   would deadlock: the same thread has to read the socket.
//! - `handle_reply` keeps a completed entry until `wait_for_response` takes
//!   it, so the waiter can still see it. The C++ hands out the promise's
//!   shared state first and then erases the map entry.
//! - The exception a C++ error reply sets on the promise becomes
//!   [`RpcError::Assert`] carrying the error's message.
//! - `std::map<variant, promise>` orders ids with `variant::operator<`. The
//!   port keeps a list and compares ids with [`Variant`] equality, with one
//!   exception: two null ids match, as they do under `operator<`, even though
//!   the C++ `operator==` says they differ.

use std::collections::BTreeMap;
use std::fmt;

use fc_base::variant::{Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;

/// The JSON-RPC version the C++ checks for and echoes.
pub const JSON_RPC_VERSION: &str = "2.0";

/// An `FC_ASSERT` failure's code: `assert_exception` is the tenth built-in
/// fc exception.
pub const ASSERT_EXCEPTION_CODE: i64 = 10;

/// `fc::rpc::error_object`.
#[derive(Clone, Debug, PartialEq)]
pub struct ErrorObject {
    /// The error code (JSON-RPC or an fc exception code).
    pub code: i64,
    /// A short human-readable message.
    pub message: String,
    /// Extra details.
    pub data: Option<Variant>,
}

impl ErrorObject {
    /// An error without data.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        ErrorObject {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// An error with data.
    pub fn with_data(code: i64, message: impl Into<String>, data: Variant) -> Self {
        ErrorObject {
            code,
            message: message.into(),
            data: Some(data),
        }
    }

    /// The reflected form: `(code)(message)(data)`.
    pub fn to_variant(&self) -> Variant {
        let mut object = MutableVariantObject::new();
        object
            .set("code", Variant::Int64(self.code))
            .set("message", Variant::String(self.message.clone()))
            .set("data", self.data.clone().unwrap_or(Variant::Null));
        Variant::Object(object.into_object())
    }
}

/// `fc::rpc::request`: a method call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    /// The caller's id, echoed in the reply.
    pub id: Option<Variant>,
    /// The method name.
    pub method: String,
    /// The positional arguments.
    pub params: Vec<Variant>,
    /// The JSON-RPC version, when the caller sent one.
    pub jsonrpc: Option<String>,
}

impl Request {
    /// Build a request.
    pub fn new(id: Option<Variant>, method: impl Into<String>, params: Vec<Variant>) -> Self {
        Request {
            id,
            method: method.into(),
            params,
            jsonrpc: None,
        }
    }

    /// Read a request from a parsed JSON value.
    ///
    /// `fc::variant::as<request>` throws on a wrong member type. The envelope
    /// checks in [`crate::rpc::websocket_api::on_message`] run first, so a
    /// missing or mistyped member can only be `params`; like the ported
    /// `on_request`, that one becomes an empty list instead of an exception.
    pub fn from_variant(value: &Variant) -> Result<Request, RpcError> {
        let object = value
            .get_object()
            .map_err(|_| RpcError::InvalidParams("the request must be an object".to_string()))?;
        Ok(Request {
            id: object.get("id").cloned(),
            method: object
                .get("method")
                .and_then(|method| method.get_string().ok())
                .unwrap_or_default()
                .to_string(),
            params: match object.get("params") {
                Some(Variant::Array(items)) => items.clone(),
                _ => Vec::new(),
            },
            jsonrpc: object
                .get("jsonrpc")
                .and_then(|version| version.get_string().ok())
                .map(str::to_string),
        })
    }

    /// The reflected form, in `FC_REFLECT` order
    /// `(id)(method)(params)(jsonrpc)`.
    ///
    /// An unset optional is omitted, like fc's `to_variant_visitor`.
    pub fn to_variant(&self) -> Variant {
        let mut object = MutableVariantObject::new();
        object
            .set("id", self.id.clone().unwrap_or(Variant::Null))
            .set("method", Variant::String(self.method.clone()))
            .set("params", Variant::Array(self.params.clone()));
        if let Some(version) = &self.jsonrpc {
            object.set("jsonrpc", Variant::String(version.clone()));
        }
        Variant::Object(object.into_object())
    }

    /// The JSON text the C++ sends.
    pub fn encode(&self) -> Result<String, json::Error> {
        json::to_string(&self.to_variant())
    }
}

/// `fc::rpc::response`: the reply.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    /// The request's id, when there was one.
    pub id: Option<Variant>,
    /// The JSON-RPC version, when the request had one.
    pub jsonrpc: Option<String>,
    /// The result of a successful call.
    pub result: Option<Variant>,
    /// The failure of a call.
    pub error: Option<ErrorObject>,
}

impl Response {
    /// The `response()` default: all members unset, which the C++ does not
    /// send.
    pub fn empty() -> Self {
        Response::default()
    }

    /// `response(id, result, version)`.
    pub fn result(id: Option<Variant>, result: Variant, jsonrpc: Option<String>) -> Self {
        Response {
            id,
            jsonrpc,
            result: Some(result),
            error: None,
        }
    }

    /// `response(id, error, version)`.
    pub fn error(id: Option<Variant>, error: ErrorObject, jsonrpc: Option<String>) -> Self {
        Response {
            id,
            jsonrpc,
            result: None,
            error: Some(error),
        }
    }

    /// Read a response from a parsed JSON value, as
    /// `fc::variant::as<fc::rpc::response>` does.
    pub fn from_variant(value: &Variant) -> Result<Response, RpcError> {
        let object = value
            .get_object()
            .map_err(|_| RpcError::InvalidParams("the response must be an object".to_string()))?;
        let error = match object.get("error") {
            Some(Variant::Object(_)) => {
                let error = object.get("error").expect("checked");
                let fields = error.get_object().expect("checked");
                Some(ErrorObject {
                    code: fields
                        .get("code")
                        .and_then(|code| code.as_int64().ok())
                        .unwrap_or_default(),
                    message: fields
                        .get("message")
                        .and_then(|message| message.get_string().ok())
                        .unwrap_or_default()
                        .to_string(),
                    data: fields.get("data").cloned().filter(|data| !data.is_null()),
                })
            }
            _ => None,
        };
        Ok(Response {
            // `optional<variant>` is unset by a JSON null, as in fc.
            id: object.get("id").cloned().filter(|id| !id.is_null()),
            jsonrpc: object
                .get("jsonrpc")
                .and_then(|version| version.get_string().ok())
                .map(str::to_string),
            result: object.get("result").cloned().filter(|result| !result.is_null()),
            error,
        })
    }

    /// Whether the C++ would send this response
    /// (`reply.id || reply.result || reply.error || reply.jsonrpc`).
    pub fn is_empty(&self) -> bool {
        self.id.is_none()
            && self.result.is_none()
            && self.error.is_none()
            && self.jsonrpc.is_none()
    }

    /// The reflected form, in `FC_REFLECT` order `(id)(jsonrpc)(result)(error)`.
    ///
    /// Unset optionals are omitted, like fc's `to_variant_visitor`.
    pub fn to_variant(&self) -> Variant {
        let mut object = MutableVariantObject::new();
        object.set("id", self.id.clone().unwrap_or(Variant::Null));
        if let Some(version) = &self.jsonrpc {
            object.set("jsonrpc", Variant::String(version.clone()));
        }
        if let Some(result) = &self.result {
            object.set("result", result.clone());
        }
        if let Some(error) = &self.error {
            object.set("error", error.to_variant());
        }
        Variant::Object(object.into_object())
    }

    /// The JSON text the C++ sends.
    pub fn encode(&self) -> Result<String, json::Error> {
        json::to_string(&self.to_variant())
    }
}

/// A failure while dispatching one RPC call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcError {
    /// `method_not_found_exception` (`-32601`).
    MethodNotFound(String),
    /// An `FC_ASSERT` failure (`assert_exception`, code 10).
    Assert(String),
    /// The parameter list has the wrong shape (`-32602`).
    InvalidParams(String),
    /// A parameter could not be converted.
    Variant(String),
    /// The method exists in a C++ API set that is not ported yet.
    NotPorted(&'static str),
    /// A remote call has no reply yet; the driver has to read one.
    Pending(String),
    /// The connection closed with a remote call outstanding.
    ConnectionClosed,
    /// Sending or receiving a websocket message failed.
    Io(String),
}

impl RpcError {
    /// The JSON-RPC or fc exception code put in `error_object::code`.
    pub fn code(&self) -> i64 {
        match self {
            RpcError::MethodNotFound(_) => -32601,
            RpcError::Assert(_) => ASSERT_EXCEPTION_CODE,
            RpcError::InvalidParams(_) | RpcError::Variant(_) => -32602,
            RpcError::NotPorted(_) => -32601,
            RpcError::Pending(_) | RpcError::ConnectionClosed | RpcError::Io(_) => -32603,
        }
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RpcError::MethodNotFound(name) => write!(f, "No method with name '{name}'"),
            RpcError::Assert(message) => write!(f, "assert_exception: {message}"),
            RpcError::InvalidParams(message) => write!(f, "invalid parameters: {message}"),
            RpcError::Variant(message) => write!(f, "variant error: {message}"),
            RpcError::NotPorted(what) => write!(f, "not ported yet: {what}"),
            RpcError::Pending(id) => write!(f, "no reply yet for request {id}"),
            RpcError::ConnectionClosed => write!(f, "connection closed"),
            RpcError::Io(message) => write!(f, "i/o error: {message}"),
        }
    }
}

impl std::error::Error for RpcError {}

impl From<VariantError> for RpcError {
    fn from(error: VariantError) -> Self {
        RpcError::Variant(error.message())
    }
}

/// The C++ `state::method`: a callable registered under a name.
pub type Method = Box<dyn FnMut(&[Variant]) -> Result<Variant, RpcError>>;

/// The C++ `state::unhandled`.
pub type Unhandled = Box<dyn FnMut(&str, &[Variant]) -> Result<Variant, RpcError>>;

/// One outstanding remote call.
struct AwaitingReply {
    id: Variant,
    reply: Option<Result<Variant, RpcError>>,
}

/// `fc::rpc::state`: the method table of one connection.
pub struct RpcState {
    next_id: u64,
    awaiting: Vec<AwaitingReply>,
    methods: BTreeMap<String, Method>,
    unhandled: Option<Unhandled>,
}

impl Default for RpcState {
    fn default() -> Self {
        RpcState {
            // `_next_id = 1`: the first remote call gets id 1.
            next_id: 1,
            awaiting: Vec::new(),
            methods: BTreeMap::new(),
            unhandled: None,
        }
    }
}

/// Whether two request ids name the same call.
///
/// `std::map<variant, ..>` uses `variant::operator<`, under which two nulls are
/// equivalent, while the C++ `operator==` returns false for them.
fn same_id(left: &Variant, right: &Variant) -> bool {
    if left.is_null() && right.is_null() {
        return true;
    }
    left == right
}

/// A request id as text, for error messages.
fn id_text(id: &Variant) -> String {
    id.to_json_string(
        fc_base::variant::OutputFormatting::LegacyGenerator,
        fc_base::variant::DEFAULT_MAX_RECURSION_DEPTH,
    )
    .unwrap_or_else(|_| format!("{id:?}"))
}

impl RpcState {
    /// An empty state.
    pub fn new() -> Self {
        RpcState::default()
    }

    /// `add_method(name, m)`: a later registration is ignored, as the C++
    /// `emplace` keeps the first.
    pub fn add_method<F>(&mut self, name: &str, method: F)
    where
        F: FnMut(&[Variant]) -> Result<Variant, RpcError> + 'static,
    {
        self.methods
            .entry(name.to_string())
            .or_insert_with(|| Box::new(method));
    }

    /// `remove_method(name)`.
    pub fn remove_method(&mut self, name: &str) {
        self.methods.remove(name);
    }

    /// Whether a method is registered.
    pub fn has_method(&self, name: &str) -> bool {
        self.methods.contains_key(name)
    }

    /// The registered method names, in map order.
    pub fn method_names(&self) -> Vec<String> {
        self.methods.keys().cloned().collect()
    }

    /// `local_call(method_name, args)`: the method, or the unhandled handler,
    /// or an `FC_ASSERT` failure.
    pub fn local_call(
        &mut self,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        if let Some(method) = self.methods.get_mut(method_name) {
            return method(args);
        }
        if let Some(unhandled) = &mut self.unhandled {
            return unhandled(method_name, args);
        }
        Err(RpcError::Assert(format!("Unknown Method: {method_name}")))
    }

    /// `on_unhandled(handler)`.
    pub fn on_unhandled<F>(&mut self, handler: F)
    where
        F: FnMut(&str, &[Variant]) -> Result<Variant, RpcError> + 'static,
    {
        self.unhandled = Some(Box::new(handler));
    }

    /// Whether an unhandled handler is installed.
    pub fn has_unhandled(&self) -> bool {
        self.unhandled.is_some()
    }

    /// `start_remote_call(method_name, args)`: allocate an id and record the
    /// call as awaiting a reply.
    pub fn start_remote_call(&mut self, method_name: &str, args: Vec<Variant>) -> Request {
        let id = Variant::Uint64(self.next_id);
        self.next_id += 1;
        self.awaiting.push(AwaitingReply {
            id: id.clone(),
            reply: None,
        });
        Request::new(Some(id), method_name, args)
    }

    /// `handle_reply(response)`: resolve the awaiting call.
    pub fn handle_reply(&mut self, response: &Response) -> Result<(), RpcError> {
        let Some(id) = &response.id else {
            let text = response.encode().unwrap_or_else(|_| format!("{response:?}"));
            return Err(RpcError::Assert(format!("Response without ID: {text}")));
        };
        let awaiting = self
            .awaiting
            .iter_mut()
            .find(|awaiting| same_id(&awaiting.id, id))
            .ok_or_else(|| {
                RpcError::Assert(format!("Unknown Response ID: {}", id_text(id)))
            })?;
        if awaiting.reply.is_some() {
            // The C++ `promise::set_value` throws when it is already satisfied.
            return Err(RpcError::Assert(format!(
                "Response ID already handled: {}",
                id_text(id)
            )));
        }
        awaiting.reply = Some(match (&response.result, &response.error) {
            (Some(result), _) => Ok(result.clone()),
            (None, Some(error)) => Err(RpcError::Assert(error.message.clone())),
            (None, None) => Ok(Variant::Null),
        });
        Ok(())
    }

    /// `wait_for_response(request_id)`: the recorded reply, or
    /// [`RpcError::Pending`] while the driver has not read one.
    pub fn wait_for_response(&mut self, request_id: &Variant) -> Result<Variant, RpcError> {
        let position = self
            .awaiting
            .iter()
            .position(|awaiting| same_id(&awaiting.id, request_id))
            .ok_or_else(|| {
                RpcError::Assert(format!("Unknown request ID: {}", id_text(request_id)))
            })?;
        match self.awaiting[position].reply.take() {
            Some(reply) => {
                self.awaiting.remove(position);
                reply
            }
            None => Err(RpcError::Pending(id_text(request_id))),
        }
    }

    /// Whether a remote call is still awaiting a reply.
    pub fn has_pending(&self, request_id: &Variant) -> bool {
        self.awaiting
            .iter()
            .any(|awaiting| same_id(&awaiting.id, request_id))
    }

    /// The number of remote calls that have not been taken yet.
    pub fn awaiting_len(&self) -> usize {
        self.awaiting.len()
    }

    /// `close()`: fail every awaiting call with `connection closed`.
    ///
    /// The C++ clears the map after setting the exceptions on the promises;
    /// the entries stay here until [`RpcState::wait_for_response`] takes them,
    /// since that is the only way a waiter can still observe the failure.
    pub fn close(&mut self) {
        for awaiting in &mut self.awaiting {
            if awaiting.reply.is_none() {
                awaiting.reply = Some(Err(RpcError::ConnectionClosed));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(actual: &Variant, expected: &Variant) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    #[test]
    fn methods_can_be_added_called_and_removed() {
        let mut state = RpcState::new();
        state.add_method("echo", |args| {
            Ok(args.first().cloned().unwrap_or(Variant::Null))
        });
        assert!(state.has_method("echo"));
        assert_eq!(state.method_names(), vec!["echo".to_string()]);
        check(
            &state.local_call("echo", &[Variant::Uint64(3)]).unwrap(),
            &Variant::Uint64(3),
        );
        state.remove_method("echo");
        assert!(!state.has_method("echo"));
        assert!(matches!(
            state.local_call("echo", &[]),
            Err(RpcError::Assert(_))
        ));
    }

    #[test]
    fn a_second_registration_is_ignored() {
        let mut state = RpcState::new();
        state.add_method("m", |_| Ok(Variant::Uint64(1)));
        state.add_method("m", |_| Ok(Variant::Uint64(2)));
        check(&state.local_call("m", &[]).unwrap(), &Variant::Uint64(1));
    }

    #[test]
    fn unhandled_takes_over_unknown_methods() {
        let mut state = RpcState::new();
        assert!(!state.has_unhandled());
        state.on_unhandled(|name, args| Ok(Variant::String(format!("{name}:{}", args.len()))));
        assert!(state.has_unhandled());
        check(
            &state.local_call("other", &[Variant::Uint64(1), Variant::Uint64(2)]).unwrap(),
            &Variant::String("other:2".to_string()),
        );
    }

    #[test]
    fn a_remote_call_allocates_ids_and_takes_its_reply() {
        let mut state = RpcState::new();
        let first = state.start_remote_call("call", vec![Variant::Uint64(1)]);
        check(first.id.as_ref().unwrap(), &Variant::Uint64(1));
        let second = state.start_remote_call("call", vec![]);
        check(second.id.as_ref().unwrap(), &Variant::Uint64(2));
        assert_eq!(state.awaiting_len(), 2);

        // Nothing has arrived yet.
        assert!(matches!(
            state.wait_for_response(first.id.as_ref().unwrap()),
            Err(RpcError::Pending(_))
        ));
        assert!(state.has_pending(first.id.as_ref().unwrap()));

        state
            .handle_reply(&Response {
                id: first.id.clone(),
                jsonrpc: Some(JSON_RPC_VERSION.to_string()),
                result: Some(Variant::Bool(true)),
                error: None,
            })
            .unwrap();
        check(
            &state.wait_for_response(first.id.as_ref().unwrap()).unwrap(),
            &Variant::Bool(true),
        );
        assert!(!state.has_pending(first.id.as_ref().unwrap()));
        assert_eq!(state.awaiting_len(), 1);

        // The reply of the second call is an error.
        state
            .handle_reply(&Response {
                id: second.id.clone(),
                jsonrpc: None,
                result: None,
                error: Some(ErrorObject::new(-32601, "Method not found")),
            })
            .unwrap();
        assert!(matches!(
            state.wait_for_response(second.id.as_ref().unwrap()),
            Err(RpcError::Assert(_))
        ));
    }

    #[test]
    fn a_reply_without_a_known_id_is_an_assert() {
        let mut state = RpcState::new();
        assert!(matches!(
            state.handle_reply(&Response::default()),
            Err(RpcError::Assert(_))
        ));
        let request = state.start_remote_call("call", vec![]);
        assert!(matches!(
            state.handle_reply(&Response {
                id: Some(Variant::Uint64(99)),
                ..Response::default()
            }),
            Err(RpcError::Assert(_))
        ));
        assert!(state.has_pending(request.id.as_ref().unwrap()));
    }

    #[test]
    fn a_reply_with_no_result_is_null() {
        let mut state = RpcState::new();
        let request = state.start_remote_call("call", vec![]);
        state
            .handle_reply(&Response {
                id: request.id.clone(),
                ..Response::default()
            })
            .unwrap();
        check(
            &state.wait_for_response(request.id.as_ref().unwrap()).unwrap(),
            &Variant::Null,
        );
    }

    #[test]
    fn a_second_reply_for_the_same_id_is_an_assert() {
        let mut state = RpcState::new();
        let request = state.start_remote_call("call", vec![]);
        let response = Response {
            id: request.id.clone(),
            result: Some(Variant::Uint64(1)),
            ..Response::default()
        };
        state.handle_reply(&response).unwrap();
        assert!(matches!(
            state.handle_reply(&response),
            Err(RpcError::Assert(_))
        ));
    }

    #[test]
    fn close_fails_the_awaiting_calls() {
        let mut state = RpcState::new();
        let request = state.start_remote_call("call", vec![]);
        state.close();
        assert_eq!(
            state.wait_for_response(request.id.as_ref().unwrap()),
            Err(RpcError::ConnectionClosed)
        );
    }

    #[test]
    fn requests_and_responses_keep_the_reflected_field_order() {
        let request = Request::new(
            Some(Variant::Uint64(1)),
            "call",
            vec![Variant::Uint64(1), Variant::String("login".to_string())],
        );
        assert_eq!(
            request.encode().unwrap(),
            r#"{"id":1,"method":"call","params":[1,"login"]}"#
        );

        let notice = Request::new(None, "notice", vec![Variant::Uint64(2)]);
        assert_eq!(
            notice.encode().unwrap(),
            r#"{"id":null,"method":"notice","params":[2]}"#
        );

        let response = Response::result(Some(Variant::Uint64(1)), Variant::Bool(true), None);
        assert_eq!(
            response.encode().unwrap(),
            r#"{"id":1,"result":true}"#
        );

        let response = Response::error(
            None,
            ErrorObject::new(-32600, "bad"),
            Some(JSON_RPC_VERSION.to_string()),
        );
        assert_eq!(
            response.encode().unwrap(),
            r#"{"id":null,"jsonrpc":"2.0","error":{"code":-32600,"message":"bad","data":null}}"#
        );
    }

    #[test]
    fn a_request_round_trips_through_its_variant() {
        let request = Request::new(
            Some(Variant::String("abc".to_string())),
            "call",
            vec![Variant::Uint64(1)],
        );
        let parsed = Request::from_variant(&request.to_variant()).unwrap();
        assert_eq!(parsed, request);

        // Non-array params become an empty list, as in the ported on_request.
        let value = json::from_string(
            r#"{"id":1,"method":"m","params":7,"jsonrpc":"2.0"}"#,
        )
        .unwrap();
        let parsed = Request::from_variant(&value).unwrap();
        assert!(parsed.params.is_empty());
        assert_eq!(parsed.method, "m");
        assert_eq!(parsed.jsonrpc.as_deref(), Some(JSON_RPC_VERSION));
    }

    #[test]
    fn a_response_round_trips_through_its_variant() {
        let response = Response::error(
            Some(Variant::Uint64(7)),
            ErrorObject::with_data(-32602, "bad", Variant::String("x".to_string())),
            Some(JSON_RPC_VERSION.to_string()),
        );
        let parsed = Response::from_variant(&response.to_variant()).unwrap();
        assert_eq!(parsed, response);
    }

    #[test]
    fn error_codes_keep_the_fc_ones() {
        assert_eq!(RpcError::MethodNotFound("m".to_string()).code(), -32601);
        assert_eq!(RpcError::Assert("a".to_string()).code(), ASSERT_EXCEPTION_CODE);
        assert_eq!(RpcError::InvalidParams("p".to_string()).code(), -32602);
        assert_eq!(RpcError::Variant("v".to_string()).code(), -32602);
        assert_eq!(RpcError::NotPorted("n").code(), -32601);
        assert_eq!(RpcError::ConnectionClosed.code(), -32603);
    }
}
