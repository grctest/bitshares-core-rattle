//! Re-exports of the ported `fc::rpc` layer, which now lives in
//! `platform-net`'s [`platform_net::rpc`] module.
//!
//! Migrated from `libraries/fc/include/fc/rpc/state.hpp`,
//! `libraries/fc/src/rpc/state.cpp` and the message half of
//! `libraries/fc/src/rpc/websocket_api.cpp`:
//!
//! | C++ | Here |
//! |---|---|
//! | `fc::rpc::request`, `response`, `error_object` | [`Request`], [`Response`], [`ErrorObject`] |
//! | `fc::rpc::state`: `add_method`, `remove_method`, `local_call`, `on_unhandled` | [`RpcState`] |
//! | `websocket_api_connection::on_message` | [`on_message`] |
//! | `websocket_api_connection::on_request` | [`on_request`] |
//!
//! The implementation is in `platform_net::rpc::state` and
//! `platform_net::rpc::websocket_api`; this module keeps the program's imports
//! stable and its tests next to the program that uses them. Its deliberate
//! differences are documented there, including the client half of `state`
//! (non-blocking remote calls) and the `fc::api<T>` reflection dispatcher
//! (`ApiSetDispatcher` in `platform_net::rpc::api_connection`).

pub use platform_net::rpc::state::{
    ErrorObject, Method, Request, Response, RpcError, RpcState, Unhandled,
    ASSERT_EXCEPTION_CODE, JSON_RPC_VERSION,
};
pub use platform_net::rpc::websocket_api::{on_message, on_request};

#[cfg(test)]
mod tests {
    use super::*;

    use fc_base::variant::Variant;

    /// `fc::variant`'s C++ `operator==` returns false for two nulls (and two
    /// bools), so the port's `PartialEq` cannot compare an actual value with
    /// an expected one. The derived `Debug` form can.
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
        check(get(error, "code"), &Variant::Int64(ASSERT_EXCEPTION_CODE));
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
    fn a_second_registration_is_ignored() {
        let mut state = RpcState::new();
        state.add_method("m", |_| Ok(Variant::Uint64(1)));
        state.add_method("m", |_| Ok(Variant::Uint64(2)));
        check(&state.local_call("m", &[]).unwrap(), &Variant::Uint64(1));
    }

    #[test]
    fn methods_can_be_removed() {
        let mut state = echo_state();
        assert_eq!(state.method_names(), vec!["echo".to_string()]);
        state.remove_method("echo");
        assert!(!state.has_method("echo"));
        assert!(state.local_call("echo", &[]).is_err());
    }

    #[test]
    fn the_response_encodes_every_field_in_order() {
        let response = Response::result(Some(Variant::Uint64(1)), Variant::Bool(true), None);
        let text = response.encode().unwrap();
        assert_eq!(text, r#"{"id":1,"result":true}"#);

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
}
