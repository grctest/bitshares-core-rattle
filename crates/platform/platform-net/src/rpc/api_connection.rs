//! Port of the `generic_api`/`api_connection` shape of
//! `libraries/fc/include/fc/rpc/api_connection.hpp`.
//!
//! | C++ | Here |
//! |---|---|
//! | `api_connection::send_call`/`send_callback`/`send_notice` | [`ApiSetDispatcher`] hosts, and [`crate::rpc::websocket_api`] for the websocket framing |
//! | `api_connection::receive_call` | [`ApiConnection::receive_call`] |
//! | `api_connection::register_callback`, `receive_callback`, `receive_notice` | [`ApiConnection`] |
//! | `generic_api`/`api<T>`/`api_base::as<T>` | [`ApiSetDispatcher`] (see below) |
//!
//! ## Why there is no `fc::api<T>`
//!
//! The C++ turns an API object into `generic_api` with `fc::api<T>`
//! reflection: a visitor walks every method of the interface, wraps it in a
//! `std::function`, and stores it by name and by index. A call's arguments are
//! converted from `fc::variant`s with the same templates, including the
//! callback arguments, which become `callback_functor`s that call back over
//! the connection. Handles to API objects are `api_id_type`s that
//! `api_base::as<T>` casts back to an interface.
//!
//! Rattle has no reflection and no runtime type casting of that kind, so the
//! port keeps the generic trait-based shape instead:
//!
//! - [`ApiSetDispatcher`] is one host for every API set id. The program that
//!   owns the API objects implements it, keeping each set's access checks and
//!   method tables (the witness node's `ApiDispatcher` does).
//! - [`ApiConnection`] wraps a dispatcher with the callback table and the
//!   maximum conversion depth.
//! - API handles are plain `u32` ids; there is no `api_base`/`any_api` to cast,
//!   because the dispatcher owns the objects.
//! - Callbacks are `FnMut(&[Variant], u32)` values registered by the program;
//!   there is no reflection to build them from a method signature.

use fc_base::variant::Variant;

use super::state::RpcError;

/// API set id 0: `database_api` (or `dummy_api`), registered first.
pub const API_SET_DATABASE: u32 = 0;

/// API set id 1: `login_api`.
pub const API_SET_LOGIN: u32 = 1;

/// The default conversion depth for API arguments and callbacks.
///
/// The C++ passes `GRAPHENE_NET_MAX_NESTED_OBJECTS` from the application; a
/// program with its own limit passes it to [`ApiConnection::with_max_depth`].
pub const DEFAULT_MAX_CONVERSION_DEPTH: u32 = 1;

/// The generic shape of one API-set host: `api_connection::receive_call`.
///
/// The witness node implements this over its login and database API sets,
/// keeping the C++ API set ids and the access checks of `login_api`.
pub trait ApiSetDispatcher {
    /// `receive_call(api_id, method_name, args)`.
    fn receive_call(
        &mut self,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError>;
}

/// The C++ `_local_callbacks` entry: a registered callback and the conversion
/// depth it was registered with.
pub type Callback =
    Box<dyn FnMut(&[Variant], u32) -> Result<Variant, RpcError>>;

/// The part of `fc::api_connection` that the RPC layer needs.
pub struct ApiConnection<D: ApiSetDispatcher> {
    dispatcher: D,
    callbacks: Vec<Callback>,
    max_conversion_depth: u32,
}

impl<D: ApiSetDispatcher> ApiConnection<D> {
    /// A connection with [`DEFAULT_MAX_CONVERSION_DEPTH`].
    pub fn new(dispatcher: D) -> Self {
        Self::with_max_depth(dispatcher, DEFAULT_MAX_CONVERSION_DEPTH)
    }

    /// A connection with an explicit conversion depth
    /// (`api_connection(uint32_t max_depth)`).
    pub fn with_max_depth(dispatcher: D, max_conversion_depth: u32) -> Self {
        ApiConnection {
            dispatcher,
            callbacks: Vec::new(),
            max_conversion_depth,
        }
    }

    /// The API-set host.
    pub fn dispatcher(&self) -> &D {
        &self.dispatcher
    }

    /// The API-set host, mutably.
    pub fn dispatcher_mut(&mut self) -> &mut D {
        &mut self.dispatcher
    }

    /// The conversion depth given to callbacks.
    pub fn max_conversion_depth(&self) -> u32 {
        self.max_conversion_depth
    }

    /// `register_callback(cb)`: the id is the index, as in the C++.
    pub fn register_callback<F>(&mut self, callback: F) -> u64
    where
        F: FnMut(&[Variant], u32) -> Result<Variant, RpcError> + 'static,
    {
        self.callbacks.push(Box::new(callback));
        (self.callbacks.len() - 1) as u64
    }

    /// The number of registered callbacks.
    pub fn callback_count(&self) -> usize {
        self.callbacks.len()
    }

    /// `receive_call(api_id, method_name, args)`.
    pub fn receive_call(
        &mut self,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        self.dispatcher.receive_call(api_id, method_name, args)
    }

    /// `receive_callback(callback_id, args)`.
    pub fn receive_callback(
        &mut self,
        callback_id: u64,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        let depth = self.max_conversion_depth;
        match self.callbacks.get_mut(callback_id as usize) {
            Some(callback) => callback(args, depth),
            None => Err(RpcError::Assert(format!(
                "no callback is registered with id {callback_id}"
            ))),
        }
    }

    /// `receive_notice(callback_id, args)`: the callback's result is dropped.
    pub fn receive_notice(
        &mut self,
        callback_id: u64,
        args: &[Variant],
    ) -> Result<(), RpcError> {
        self.receive_callback(callback_id, args)?;
        Ok(())
    }
}

/// The API-set host of a bare [`RpcState`], for tests and for programs whose
/// methods are all registered directly on the state.
///
/// Its API sets are empty, so every call is a `method_not_found_exception`.
#[derive(Default)]
pub struct EmptyApiSets;

impl ApiSetDispatcher for EmptyApiSets {
    fn receive_call(
        &mut self,
        _api_id: u32,
        method_name: &str,
        _args: &[Variant],
    ) -> Result<Variant, RpcError> {
        Err(RpcError::MethodNotFound(method_name.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sets {
        calls: Vec<(u32, String, usize)>,
    }

    impl ApiSetDispatcher for Sets {
        fn receive_call(
            &mut self,
            api_id: u32,
            method_name: &str,
            args: &[Variant],
        ) -> Result<Variant, RpcError> {
            self.calls
                .push((api_id, method_name.to_string(), args.len()));
            if api_id == API_SET_LOGIN {
                Ok(Variant::Uint64(1))
            } else {
                Ok(Variant::Null)
            }
        }
    }

    fn connection() -> ApiConnection<Sets> {
        ApiConnection::with_max_depth(
            Sets { calls: Vec::new() },
            // Any non-default depth shows that callbacks get the connection's.
            3,
        )
    }

    /// `fc::variant`'s C++ `operator==` returns false for two nulls, so
    /// compare the derived `Debug` forms.
    fn check(actual: &Variant, expected: &Variant) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    #[test]
    fn calls_go_to_the_dispatcher_with_their_api_set() {
        let mut connection = connection();
        check(
            &connection.receive_call(API_SET_LOGIN, "login", &[]).unwrap(),
            &Variant::Uint64(1),
        );
        check(
            &connection
                .receive_call(API_SET_DATABASE, "get_accounts", &[Variant::Null])
                .unwrap(),
            &Variant::Null,
        );
        assert_eq!(
            connection.dispatcher().calls,
            vec![
                (API_SET_LOGIN, "login".to_string(), 0),
                (API_SET_DATABASE, "get_accounts".to_string(), 1),
            ]
        );
    }

    #[test]
    fn callbacks_are_registered_by_index_and_get_the_depth() {
        let mut connection = connection();
        let id = connection.register_callback(|args, depth| {
            Ok(Variant::String(format!("{depth}:{}", args.len())))
        });
        assert_eq!(id, 0);
        assert_eq!(connection.callback_count(), 1);
        assert_eq!(
            connection.receive_callback(0, &[Variant::Null, Variant::Null]),
            Ok(Variant::String("3:2".to_string()))
        );
        assert_eq!(
            connection.receive_notice(0, &[Variant::Null]),
            Ok(())
        );
    }

    #[test]
    fn an_unknown_callback_is_an_assert() {
        let mut connection = connection();
        assert!(matches!(
            connection.receive_callback(3, &[]),
            Err(RpcError::Assert(_))
        ));
        assert!(matches!(
            connection.receive_notice(3, &[]),
            Err(RpcError::Assert(_))
        ));
    }
}
