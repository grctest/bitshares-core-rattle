//! The websocket JSON-RPC client that the delayed node uses, port of the
//! `fc::rpc::websocket_api_connection` and `fc::api<database_api>` parts of
//! `delayed_node_plugin.cpp`.
//!
//! The fc RPC protocol is JSON-RPC 2.0 with three methods:
//!
//! | Method | Direction | Meaning |
//! |---|---|---|
//! | `call` | client to server | `params: [api_id, method_name, [args...]]` |
//! | `callback` | server to client | `params: [callback_id, [args...]]` |
//! | `notice` | server to client | like `callback`, without a result |
//!
//! A local callback is registered in the connection and its index is sent as
//! an argument; the server later sends `callback` with that index. That is
//! how `database_api::set_block_applied_callback` works.
//!
//! ## Deliberate differences
//!
//! - The C++ connection runs its message handlers on fc's scheduler. Here
//!   [`WebsocketDatabaseApi`] is synchronous: [`WebsocketDatabaseApi::call`]
//!   sends a request and reads messages until its response, dispatching
//!   callbacks on the way.
//! - `fc::api<T>`'s compile-time method table is a hand-written trait,
//!   [`RemoteDatabaseApi`], with the three methods the delayed node calls.

use std::io;

use fc_base::variant::{FromVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;
use platform_net::websocket::{Message as WsMessage, WebSocket};

use chain_core::global::DynamicGlobalPropertyObject;
use protocol::core::block::SignedBlock;
use protocol::types::hash_types::BlockIdType;

/// `GRAPHENE_NET_MAX_NESTED_OBJECTS` for the RPC connection's conversions.
pub const NET_MAX_NESTED_OBJECTS: u32 = 250;

/// `GRAPHENE_MAX_NESTED_OBJECTS` for object conversions.
pub const MAX_NESTED_OBJECTS: u32 = 200;

/// The API set id that `get_remote_api<database_api>(0)` registers.
pub const DATABASE_API_ID: u32 = 0;

/// The failures of the RPC client.
#[derive(Debug)]
pub enum RpcError {
    /// The websocket transport failed.
    Io(io::Error),
    /// A JSON text could not be parsed or written.
    Json(json::Error),
    /// A message had the wrong shape or a value did not convert.
    Variant(VariantError),
    /// The server answered with a JSON-RPC error.
    Remote {
        /// The JSON-RPC error code.
        code: i64,
        /// The error message.
        message: String,
    },
    /// The connection closed before the response arrived.
    Closed,
    /// The server sent a message that is neither a response nor a callback.
    UnexpectedMessage(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Io(error) => write!(f, "{error}"),
            RpcError::Json(error) => write!(f, "{error}"),
            RpcError::Variant(error) => write!(f, "{error:?}"),
            RpcError::Remote { code, message } => {
                write!(f, "RPC error {code}: {message}")
            }
            RpcError::Closed => write!(f, "the connection closed"),
            RpcError::UnexpectedMessage(text) => write!(f, "unexpected message: {text}"),
        }
    }
}

impl std::error::Error for RpcError {}

impl From<io::Error> for RpcError {
    fn from(error: io::Error) -> Self {
        RpcError::Io(error)
    }
}

impl From<json::Error> for RpcError {
    fn from(error: json::Error) -> Self {
        RpcError::Json(error)
    }
}

impl From<VariantError> for RpcError {
    fn from(error: VariantError) -> Self {
        RpcError::Variant(error)
    }
}

/// The `database_api` methods the delayed node calls.
pub trait RemoteDatabaseApi {
    /// `get_dynamic_global_properties()`.
    fn get_dynamic_global_properties(&mut self) -> Result<DynamicGlobalPropertyObject, RpcError>;

    /// `get_block(block_num)`.
    fn get_block(&mut self, block_num: u32) -> Result<Option<SignedBlock>, RpcError>;

    /// `set_block_applied_callback(callback)`.
    ///
    /// The callback receives the block id variant that the server sends.
    fn set_block_applied_callback(
        &mut self,
        callback: Box<dyn FnMut(&Variant)>,
    ) -> Result<(), RpcError>;

    /// Dispatch messages that arrived without a call, if the transport can
    /// read them without blocking. The synchronous websocket client
    /// dispatches during calls, so it returns 0.
    fn process_pending(&mut self) -> Result<usize, RpcError>;
}

/// One incoming JSON-RPC message, after callback dispatch.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// A response to the request with this id.
    Response {
        /// The request id.
        id: u64,
        /// The result, or the error code and message.
        result: Result<Variant, (i64, String)>,
    },
    /// A callback or notice, already dispatched.
    Notification,
}

/// `call_request`: the variant of one RPC call.
///
/// `{"id": id, "method": "call", "params": [api_id, method, params],
/// "jsonrpc": "2.0"}`.
pub fn call_request(id: u64, api_id: u32, method: &str, params: Vec<Variant>) -> Variant {
    let mut object = MutableVariantObject::new();
    object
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
    object.as_variant()
}

/// Read one incoming text message: dispatch a `callback`/`notice` to the
/// matching local callback, and return a response.
pub fn handle_incoming(
    callbacks: &mut [Box<dyn FnMut(&Variant)>],
    text: &str,
) -> Result<Incoming, RpcError> {
    let variant = json::from_string(text)?;
    let object = variant.get_object()?;

    if let Some(method) = object.get("method") {
        let method = method.as_string()?;
        match method.as_str() {
            "callback" | "notice" => {
                let params = object
                    .get("params")
                    .ok_or_else(|| RpcError::UnexpectedMessage(text.to_string()))?
                    .get_array()?;
                if params.len() != 2 {
                    return Err(RpcError::UnexpectedMessage(text.to_string()));
                }
                let callback_id = params[0].as_uint64()? as usize;
                if let Some(callback) = callbacks.get_mut(callback_id) {
                    callback(&params[1]);
                }
                return Ok(Incoming::Notification);
            }
            _ => return Err(RpcError::UnexpectedMessage(text.to_string())),
        }
    }

    let id = object
        .get("id")
        .ok_or_else(|| RpcError::UnexpectedMessage(text.to_string()))?
        .as_uint64()?;
    let result = match object.get("error") {
        Some(error) => {
            let error = error.get_object()?;
            let code = error
                .get("code")
                .map(|code| code.as_int64().unwrap_or(0))
                .unwrap_or(0);
            let message = error
                .get("message")
                .map(|message| message.as_string().unwrap_or_default())
                .unwrap_or_default();
            Err((code, message))
        }
        None => Ok(object.get("result").cloned().unwrap_or(Variant::Null)),
    };
    Ok(Incoming::Response { id, result })
}

/// The websocket implementation of [`RemoteDatabaseApi`].
pub struct WebsocketDatabaseApi {
    socket: WebSocket,
    next_id: u64,
    callbacks: Vec<Box<dyn FnMut(&Variant)>>,
}

impl WebsocketDatabaseApi {
    /// `websocket_client::connect(remote_endpoint)`.
    pub fn connect(endpoint: &str) -> Result<Self, RpcError> {
        let socket = WebSocket::connect(endpoint, &[])?;
        Ok(WebsocketDatabaseApi {
            socket,
            next_id: 0,
            callbacks: Vec::new(),
        })
    }

    /// Build from an already connected socket (tests, and a caller that
    /// made its own connection).
    pub fn from_socket(socket: WebSocket) -> Self {
        WebsocketDatabaseApi {
            socket,
            next_id: 0,
            callbacks: Vec::new(),
        }
    }

    /// The underlying socket.
    pub fn socket(&self) -> &WebSocket {
        &self.socket
    }

    /// The local callback table.
    pub fn callbacks(&self) -> usize {
        self.callbacks.len()
    }

    /// Send one text message.
    fn send_text(&mut self, text: &str) -> Result<(), RpcError> {
        self.socket.send_text(text).map_err(RpcError::Io)
    }

    /// Read one text message, answering pings as `recv_auto` does.
    fn recv_text(&mut self) -> Result<String, RpcError> {
        loop {
            match self.socket.recv_auto().map_err(RpcError::Io)? {
                WsMessage::Text(text) => return Ok(text),
                WsMessage::Binary(data) => {
                    return String::from_utf8(data)
                        .map_err(|_| RpcError::UnexpectedMessage("binary message".to_string()));
                }
                WsMessage::Close(_) => return Err(RpcError::Closed),
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            }
        }
    }

    /// Send a call and wait for its response, dispatching callbacks.
    pub fn call(
        &mut self,
        api_id: u32,
        method: &str,
        params: Vec<Variant>,
    ) -> Result<Variant, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let request = call_request(id, api_id, method, params);
        let text = json::to_string(&request)?;
        self.send_text(&text)?;
        loop {
            let reply = self.recv_text()?;
            if let Incoming::Response {
                id: reply_id,
                result,
            } = handle_incoming(&mut self.callbacks, &reply)?
            {
                if reply_id == id {
                    return match result {
                        Ok(value) => Ok(value),
                        Err((code, message)) => Err(RpcError::Remote { code, message }),
                    };
                }
            }
        }
    }
}

impl RemoteDatabaseApi for WebsocketDatabaseApi {
    fn get_dynamic_global_properties(&mut self) -> Result<DynamicGlobalPropertyObject, RpcError> {
        let result = self.call(DATABASE_API_ID, "get_dynamic_global_properties", Vec::new())?;
        Ok(DynamicGlobalPropertyObject::from_variant(
            &result,
            MAX_NESTED_OBJECTS,
        )?)
    }

    fn get_block(&mut self, block_num: u32) -> Result<Option<SignedBlock>, RpcError> {
        let result = self.call(DATABASE_API_ID, "get_block", vec![Variant::from(block_num)])?;
        Ok(Option::<SignedBlock>::from_variant(
            &result,
            MAX_NESTED_OBJECTS,
        )?)
    }

    fn set_block_applied_callback(
        &mut self,
        callback: Box<dyn FnMut(&Variant)>,
    ) -> Result<(), RpcError> {
        let callback_id = self.callbacks.len() as u64;
        self.callbacks.push(callback);
        self.call(
            DATABASE_API_ID,
            "set_block_applied_callback",
            vec![Variant::from(callback_id)],
        )?;
        Ok(())
    }

    fn process_pending(&mut self) -> Result<usize, RpcError> {
        // The synchronous socket has no non-blocking read; callbacks are
        // dispatched inside `call`.
        Ok(0)
    }
}

/// Convert a block-id callback argument.
pub fn block_id_from_callback(variant: &Variant) -> Result<BlockIdType, RpcError> {
    Ok(BlockIdType::from_variant(variant, MAX_NESTED_OBJECTS)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;

    use fc_base::variant::ToVariant;

    #[test]
    fn call_request_has_the_fc_rpc_shape() {
        let request = call_request(7, 0, "get_block", vec![Variant::from(3u32)]);
        let object = request.get_object().unwrap();
        assert_eq!(object.get("id").unwrap().as_uint64().unwrap(), 7);
        assert_eq!(object.get("method").unwrap().as_string().unwrap(), "call");
        assert_eq!(object.get("jsonrpc").unwrap().as_string().unwrap(), "2.0");
        let params = object.get("params").unwrap().get_array().unwrap();
        assert_eq!(params.len(), 3);
        assert_eq!(params[0].as_uint64().unwrap(), 0);
        assert_eq!(params[1].as_string().unwrap(), "get_block");
        assert_eq!(params[2].get_array().unwrap(), &[Variant::from(3u32)]);
    }

    #[test]
    fn responses_carry_the_result_or_error() {
        let mut callbacks: Vec<Box<dyn FnMut(&Variant)>> = Vec::new();
        let incoming =
            handle_incoming(&mut callbacks, r#"{"id":3,"result":"ok","jsonrpc":"2.0"}"#).unwrap();
        assert_eq!(
            incoming,
            Incoming::Response {
                id: 3,
                result: Ok(Variant::from("ok"))
            }
        );

        let incoming = handle_incoming(
            &mut callbacks,
            r#"{"id":4,"error":{"code":-32601,"message":"unknown method"}}"#,
        )
        .unwrap();
        assert_eq!(
            incoming,
            Incoming::Response {
                id: 4,
                result: Err((-32601, "unknown method".to_string()))
            }
        );
    }

    #[test]
    fn callback_messages_are_dispatched_by_id() {
        let seen: Rc<RefCell<Vec<Variant>>> = Rc::new(RefCell::new(Vec::new()));
        let captured = seen.clone();
        let mut callbacks: Vec<Box<dyn FnMut(&Variant)>> = vec![Box::new(move |value| {
            captured.borrow_mut().push(value.clone())
        })];
        let incoming = handle_incoming(
            &mut callbacks,
            r#"{"method":"callback","params":[0,["1.2.3"]]}"#,
        )
        .unwrap();
        assert_eq!(incoming, Incoming::Notification);
        assert_eq!(seen.borrow().len(), 1);

        // An unknown callback id is ignored.
        let incoming = handle_incoming(
            &mut callbacks,
            r#"{"method":"callback","params":[9,["1.2.3"]]}"#,
        )
        .unwrap();
        assert_eq!(incoming, Incoming::Notification);
        assert_eq!(seen.borrow().len(), 1);
    }

    #[test]
    fn block_id_callback_argument_converts() {
        let id = BlockIdType::from_bytes([3u8; 20]);
        let variant = id.to_variant(MAX_NESTED_OBJECTS).unwrap();
        assert_eq!(block_id_from_callback(&variant).unwrap(), id);
    }
}
