//! Debug-witness operations.
//!
//! Ports `wallet_debug.cpp`: the `dbg_*` methods forward to `debug_api`.
//! [`RemoteNode`] carries those calls, so the wallet stays independent of the
//! debug-witness crate.

use fc_base::variant::Variant;

use crate::error::WalletResult;
use crate::remote::RemoteNode;
use crate::wallet::WalletApi;

impl<R: RemoteNode> WalletApi<R> {
    /// `wallet_api::use_debug_api`: no-op, since the remote already
    /// implements what it supports.
    pub fn use_debug_api(&self) {}

    /// `wallet_api::dbg_make_uia`.
    pub fn dbg_make_uia(&self, creator: &str, symbol: &str) -> WalletResult<()> {
        self.remote.dbg_make_uia(creator, symbol)
    }

    /// `wallet_api::dbg_make_mia`.
    pub fn dbg_make_mia(&self, creator: &str, symbol: &str) -> WalletResult<()> {
        self.remote.dbg_make_mia(creator, symbol)
    }

    /// `wallet_api::dbg_push_blocks`.
    pub fn dbg_push_blocks(&self, src_filename: &str, count: u32) -> WalletResult<()> {
        self.remote.dbg_push_blocks(src_filename, count)
    }

    /// `wallet_api::dbg_generate_blocks`.
    pub fn dbg_generate_blocks(&self, debug_wif_key: &str, count: u32) -> WalletResult<()> {
        self.remote.dbg_generate_blocks(debug_wif_key, count)
    }

    /// `wallet_api::dbg_stream_json_objects`.
    pub fn dbg_stream_json_objects(&self, filename: &str) -> WalletResult<()> {
        self.remote.dbg_stream_json_objects(filename)
    }

    /// `wallet_api::dbg_update_object`.
    pub fn dbg_update_object(&self, update: &Variant) -> WalletResult<()> {
        self.remote.dbg_update_object(update)
    }
}
