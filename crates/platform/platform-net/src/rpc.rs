//! `fc::rpc`: the JSON-RPC method table, the websocket API connection, the
//! API-set dispatcher and the CLI client.
//!
//! Migrated from `libraries/fc/include/fc/rpc/*` and
//! `libraries/fc/src/rpc/*`:
//!
//! | module | C++ sources |
//! |---|---|
//! | [`state`] | `rpc/state.hpp`, `rpc/state.cpp` |
//! | [`api_connection`] | `rpc/api_connection.hpp` (the `generic_api` shape) |
//! | [`websocket_api`] | `rpc/websocket_api.hpp`, `rpc/websocket_api.cpp` |
//! | [`cli`] | `rpc/cli.hpp`, `rpc/cli.cpp` |
//!
//! The C++ builds one `generic_api` per registered API object with `fc::api<T>`
//! reflection, and the websocket connection owns an `api_connection` with a
//! vector of them. Rattle has no reflection, so [`api_connection`] keeps the
//! generic shape: [`api_connection::ApiSetDispatcher`] is the interface an API
//! set host implements, and [`api_connection::ApiConnection`] adds the
//! callback table and conversion depth around it. API set ids 0
//! (`database_api`/`dummy_api`) and 1 (`login_api`) stay
//! [`api_connection::API_SET_DATABASE`] and
//! [`api_connection::API_SET_LOGIN`], and the programs that own the API
//! objects keep their access checks.

pub mod api_connection;
pub mod cli;
pub mod state;
pub mod websocket_api;
