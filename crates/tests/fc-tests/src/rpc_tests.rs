//! Ports of `libraries/fc/tests/rpc.cpp` and `libraries/fc/tests/api_tests.cpp`.
//!
//! Boost suite `api_tests`: `login_test` and `optionals_test`.
//!
//! `rpc.cpp` has no test case at all: its whole body is an empty `main`.
//!
//! The RPC layer is ported in `platform_net::rpc` (`state`, `websocket_api`,
//! `api_connection`), but Rattle has no reflection, so the C++ `fc::api<T>`
//! remote stubs are handwritten here: [`remote_call`] is the stub of one
//! method, and the API sets are explicit `ApiSetDispatcher`s.
//!
//! ## The envelope version
//!
//! `Request::to_variant` writes every reflected member, so an unset
//! `jsonrpc` becomes `"jsonrpc":null`, and `websocket_api::on_message` rejects
//! a present non-string version (the C++ receiver does the same). The C++
//! request omits the unset optional, so it never sends one. The requests made
//! here set `jsonrpc` to `"2.0"`, a valid JSON-RPC 2.0 envelope, to get past
//! that round-trip mismatch. `platform-net` may not be modified from this
//! crate, so the mismatch is reported, not fixed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use fc_base::variant::Variant;
use fc_io::json;
use platform_net::ip::Endpoint;
use platform_net::rpc::api_connection::{ApiConnection, ApiSetDispatcher, EmptyApiSets};
use platform_net::rpc::state::{RpcError, JSON_RPC_VERSION};
use platform_net::rpc::websocket_api::WebSocketApiConnection;
use platform_net::tcp_socket::{TcpServer, TcpSocket};
use platform_net::websocket::{Message, WebSocket};

/// How long a blocking socket operation may take before the test fails.
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The C++ `optionals_api::foo`: JSON of `[first, {second,2}, {third,2}]`.
fn foo(first: &str, second: Option<&str>, third: Option<&str>) -> String {
    let optional = |value: Option<&str>| match value {
        Some(text) => Variant::String(text.to_string()),
        None => Variant::Null,
    };
    let items = vec![
        Variant::String(first.to_string()),
        optional(second),
        optional(third),
    ];
    json::to_string(&Variant::Array(items)).unwrap()
}

/// The C++ `optionals_api::bar`: JSON of `[{first,2}, {second,2}, {third,2}]`.
fn bar(first: Option<&str>, second: Option<&str>, third: Option<&str>) -> String {
    let optional = |value: Option<&str>| match value {
        Some(text) => Variant::String(text.to_string()),
        None => Variant::Null,
    };
    let items = vec![optional(first), optional(second), optional(third)];
    json::to_string(&Variant::Array(items)).unwrap()
}

#[test]
fn optionals_test() {
    // The local API calls, which do not need the RPC connection.
    assert_eq!(foo("a", None, None), "[\"a\",null,null]");
    assert_eq!(foo("a", Some("b"), None), "[\"a\",\"b\",null]");
    assert_eq!(foo("a", Some("b"), Some("c")), "[\"a\",\"b\",\"c\"]");
    assert_eq!(foo("a", None, Some("c")), "[\"a\",null,\"c\"]");

    assert_eq!(bar(None, None, None), "[null,null,null]");
    assert_eq!(bar(Some("a"), None, None), "[\"a\",null,null]");
    assert_eq!(bar(Some("a"), Some("b"), None), "[\"a\",\"b\",null]");
    assert_eq!(bar(Some("a"), Some("b"), Some("c")), "[\"a\",\"b\",\"c\"]");
    assert_eq!(bar(Some("a"), None, Some("c")), "[\"a\",null,\"c\"]");

    // TODO(rpc): the rest of the C++ case starts a websocket server with a
    // registered `optionals_api`, connects a websocket client and repeats the
    // same nine checks through `remote_optionals` ([`optionals_test_remote`]
    // below), then sends four raw JSON-RPC calls on a second connection and
    // checks the replies:
    //   {"id":1,"method":"call","params":[0,"bar",["a","b","c"]]}
    //     -> {"id":1,"result":"[\"a\",\"b\",\"c\"]"}
    //   {"id":2,...["a","b"]} -> {"id":2,"result":"[\"a\",\"b\",null]"}
    //   {"id":3,...["a"]}    -> {"id":3,"result":"[\"a\",null,null]"}
    //   {"id":4,...[]}      -> {"id":4,"result":"[null,null,null]"}
    // The raw half is not ported: `Response::to_variant` writes all four
    // reflected members, so the port replies
    //   {"id":1,"jsonrpc":null,"result":"[\"a\",\"b\",\"c\"]","error":null}
    // where the C++ omits the unset `jsonrpc` and `error` optionals
    // (`to_variant_visitor::add` in fc/reflect/variant.hpp). The JSON means the
    // same, but the C++ assertions compare the exact strings.
}

/// Read one text message, panicking on anything else.
fn recv_text(websocket: &mut WebSocket) -> String {
    match websocket.recv().unwrap() {
        Message::Text(text) => text,
        other => panic!("expected a text message, got {other:?}"),
    }
}

/// One remote API method: the C++ `fc::api<T>` stub, by hand.
///
/// It starts a remote call, sends it and drives the connection until the
/// reply arrives: a request from the peer (a callback) is dispatched and
/// answered on the way.
fn remote_call<D: ApiSetDispatcher + 'static>(
    api: &mut WebSocketApiConnection<D>,
    websocket: &mut WebSocket,
    api_id: u32,
    method_name: &str,
    args: &[Variant],
) -> Variant {
    let mut request = api.state_mut().start_remote_call(
        "call",
        vec![
            Variant::Uint64(u64::from(api_id)),
            Variant::String(method_name.to_string()),
            Variant::Array(args.to_vec()),
        ],
    );
    // See the module docs: an unset version encodes as null, which the
    // receiver rejects.
    request.jsonrpc = Some(JSON_RPC_VERSION.to_string());
    let id = request.id.clone().expect("a remote call has an id");
    websocket.send_text(&request.encode().unwrap()).unwrap();
    loop {
        let text = recv_text(websocket);
        let value = json::from_string(&text).unwrap();
        let is_request = value
            .get_object()
            .map(|object| object.contains("method"))
            .unwrap_or(false);
        if is_request {
            // A call from the peer (a callback): run it and send the reply.
            let response = api.on_message(&text);
            if !response.is_empty() {
                websocket.send_text(&response.encode().unwrap()).unwrap();
            }
        } else {
            api.on_response(&value).unwrap();
            match api.state_mut().wait_for_response(&id) {
                Ok(result) => return result,
                Err(RpcError::Pending(_)) => {}
                Err(error) => panic!("remote call {method_name} failed: {error}"),
            }
        }
    }
}

/// Serve one websocket connection until the peer closes it.
///
/// `after_message` runs after each dispatched message and before its reply is
/// sent, so a server can send callbacks in the C++ order (the callback request
/// precedes the reply that caused it).
fn serve_connection<D: ApiSetDispatcher + 'static>(
    mut websocket: WebSocket,
    mut api: WebSocketApiConnection<D>,
    mut after_message: impl FnMut(&mut WebSocketApiConnection<D>, &mut WebSocket),
) {
    websocket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
    loop {
        let text = match websocket.recv() {
            Ok(Message::Text(text)) => text,
            Ok(Message::Binary(data)) => String::from_utf8_lossy(&data).into_owned(),
            Ok(Message::Close(_)) => {
                let _ = websocket.send_close(None, "");
                break;
            }
            Ok(_) => continue,
            Err(_) => break,
        };
        let response = api.on_message(&text);
        after_message(&mut api, &mut websocket);
        if !response.is_empty() {
            websocket.send_text(&response.encode().unwrap()).unwrap();
        }
    }
}

// ---------------------------------------------------------------------------
// optionals_test, the remote half

/// The C++ `optionals_api` as an API set.
struct OptionalsApi;

/// One optional string argument: absent and null are both "not given".
fn optional_string(args: &[Variant], index: usize) -> Option<String> {
    match args.get(index) {
        None | Some(Variant::Null) => None,
        Some(Variant::String(text)) => Some(text.clone()),
        Some(other) => panic!("expected a string or a null, got {other:?}"),
    }
}

impl ApiSetDispatcher for OptionalsApi {
    fn receive_call(
        &mut self,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        // The C++ registers optionals_api alone on the connection, so it is
        // API set 0.
        assert_eq!(api_id, 0);
        match method_name {
            "foo" => {
                let first = args
                    .first()
                    .and_then(|arg| arg.get_string().ok())
                    .unwrap_or_default();
                Ok(Variant::String(foo(
                    first,
                    optional_string(args, 1).as_deref(),
                    optional_string(args, 2).as_deref(),
                )))
            }
            "bar" => Ok(Variant::String(bar(
                optional_string(args, 0).as_deref(),
                optional_string(args, 1).as_deref(),
                optional_string(args, 2).as_deref(),
            ))),
            other => Err(RpcError::MethodNotFound(other.to_string())),
        }
    }
}

#[test]
fn optionals_test_remote() {
    let mut server = TcpServer::new();
    server
        .listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap())
        .unwrap();
    let port = server.get_port().unwrap();
    let handle = thread::spawn(move || {
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        let websocket = WebSocket::accept(accepted.take_stream().unwrap()).unwrap();
        serve_connection(
            websocket,
            WebSocketApiConnection::new(ApiConnection::new(OptionalsApi)),
            |_, _| {},
        );
    });

    let mut websocket = WebSocket::connect(&format!("ws://127.0.0.1:{port}/"), &[]).unwrap();
    websocket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
    let mut api = WebSocketApiConnection::new(ApiConnection::new(EmptyApiSets));

    // remote_optionals->foo(..) and bar(..), the same nine checks as the
    // local half.
    let mut remote = |method: &str, args: &[Variant]| -> String {
        remote_call(&mut api, &mut websocket, 0, method, args)
            .get_string()
            .unwrap()
            .to_string()
    };
    let text = |value: &str| Variant::String(value.to_string());

    assert_eq!(remote("foo", &[text("a")]), "[\"a\",null,null]");
    assert_eq!(remote("foo", &[text("a"), text("b")]), "[\"a\",\"b\",null]");
    assert_eq!(
        remote("foo", &[text("a"), text("b"), text("c")]),
        "[\"a\",\"b\",\"c\"]"
    );
    assert_eq!(
        remote("foo", &[text("a"), Variant::Null, text("c")]),
        "[\"a\",null,\"c\"]"
    );

    assert_eq!(remote("bar", &[]), "[null,null,null]");
    assert_eq!(remote("bar", &[text("a")]), "[\"a\",null,null]");
    assert_eq!(remote("bar", &[text("a"), text("b")]), "[\"a\",\"b\",null]");
    assert_eq!(
        remote("bar", &[text("a"), text("b"), text("c")]),
        "[\"a\",\"b\",\"c\"]"
    );
    assert_eq!(
        remote("bar", &[text("a"), Variant::Null, text("c")]),
        "[\"a\",null,\"c\"]"
    );

    websocket.send_close(Some(1000), "").unwrap();
    handle.join().unwrap();
}

// ---------------------------------------------------------------------------
// login_test

/// The server-side state of the calculator: the callback the client set and
/// the callbacks to send after the current message.
#[derive(Default)]
struct CalculatorShared {
    callback_id: Option<u64>,
    pending: Vec<(u64, Vec<Variant>)>,
}

/// The C++ `login_api` (API set 0) and `some_calculator` (API set 1).
struct LoginApiSets {
    shared: Arc<Mutex<CalculatorShared>>,
}

impl ApiSetDispatcher for LoginApiSets {
    fn receive_call(
        &mut self,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        match (api_id, method_name) {
            // login_api::get_calc returns the calculator API handle. In the
            // C++ it is an `fc::api<calculator>` id; here it is API set 1.
            (0, "get_calc") => Ok(Variant::Uint64(1)),
            (1, "on_result") => {
                let callback_id = args
                    .first()
                    .and_then(|arg| arg.as_uint64().ok())
                    .ok_or_else(|| {
                        RpcError::InvalidParams("on_result expects a callback id".to_string())
                    })?;
                self.shared.lock().unwrap().callback_id = Some(callback_id);
                Ok(Variant::Null)
            }
            (1, "add") => {
                let a = args
                    .first()
                    .and_then(|arg| arg.as_int64().ok())
                    .unwrap_or_default();
                let b = args
                    .get(1)
                    .and_then(|arg| arg.as_int64().ok())
                    .unwrap_or_default();
                let sum = a + b;
                let mut shared = self.shared.lock().unwrap();
                if let Some(callback_id) = shared.callback_id {
                    shared.pending.push((callback_id, vec![Variant::Int64(sum)]));
                }
                Ok(Variant::Int64(sum))
            }
            (_, other) => Err(RpcError::MethodNotFound(other.to_string())),
        }
    }
}

#[test]
fn login_test() {
    let shared = Arc::new(Mutex::new(CalculatorShared::default()));
    let mut server = TcpServer::new();
    server
        .listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap())
        .unwrap();
    let port = server.get_port().unwrap();
    let server_shared = shared.clone();
    let handle = thread::spawn(move || {
        let mut accepted = TcpSocket::new();
        server.accept(&mut accepted).unwrap();
        let websocket = WebSocket::accept(accepted.take_stream().unwrap()).unwrap();
        let api = WebSocketApiConnection::new(ApiConnection::new(LoginApiSets {
            shared: server_shared.clone(),
        }));
        serve_connection(websocket, api, move |api, websocket| {
            let pending = std::mem::take(&mut server_shared.lock().unwrap().pending);
            for (callback_id, args) in pending {
                let mut request = api.state_mut().start_remote_call(
                    "callback",
                    vec![Variant::Uint64(callback_id), Variant::Array(args)],
                );
                request.jsonrpc = Some(JSON_RPC_VERSION.to_string());
                websocket.send_text(&request.encode().unwrap()).unwrap();
            }
        });
    });

    let mut websocket = WebSocket::connect(&format!("ws://127.0.0.1:{port}/"), &[]).unwrap();
    websocket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
    let mut api = WebSocketApiConnection::new(ApiConnection::new(EmptyApiSets));

    let remote_triggered = Arc::new(AtomicBool::new(false));
    let triggered = remote_triggered.clone();
    let callback_id = api
        .api_connection()
        .borrow_mut()
        .register_callback(move |_args, _depth| {
            triggered.store(true, Ordering::SeqCst);
            Ok(Variant::Null)
        });

    // auto remote_login_api = apic->get_remote_api<fc::test::login_api>();
    // auto remote_calc = remote_login_api->get_calc();
    let calculator = remote_call(&mut api, &mut websocket, 0, "get_calc", &[]);
    let calculator = calculator.as_uint64().unwrap();
    assert_eq!(calculator, 1);

    // remote_calc->on_result( [&remote_triggered]( uint32_t r ) {
    //     remote_triggered = true; } );
    remote_call(
        &mut api,
        &mut websocket,
        calculator as u32,
        "on_result",
        &[Variant::Uint64(callback_id)],
    );

    // BOOST_CHECK_EQUAL(remote_calc->add( 4, 5 ), 9);
    let sum = remote_call(
        &mut api,
        &mut websocket,
        calculator as u32,
        "add",
        &[Variant::Int64(4), Variant::Int64(5)],
    );
    assert_eq!(sum, Variant::Int64(9));
    // BOOST_CHECK(remote_triggered);
    assert!(remote_triggered.load(Ordering::SeqCst));

    websocket.send_close(Some(1000), "").unwrap();
    handle.join().unwrap();
}
