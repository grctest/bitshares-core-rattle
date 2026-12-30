//! Network-node operations.
//!
//! Ports `wallet_network.cpp`. The C++ lazily connects to `network_node_api`;
//! here that API is part of [`RemoteNode`], so the methods simply delegate and
//! a node without it returns [`WalletError::Unsupported`].

use fc_base::variant::Variant;

use crate::error::{WalletError, WalletResult};
use crate::remote::RemoteNode;
use crate::wallet::WalletApi;

impl<R: RemoteNode> WalletApi<R> {
    /// `wallet_api::use_network_node_api`: no-op, since the remote already
    /// implements what it supports.
    pub fn use_network_node_api(&self) {}

    /// `wallet_api::network_add_nodes`.
    pub fn network_add_nodes(&self, nodes: &[String]) -> WalletResult<()> {
        self.remote.network_add_nodes(nodes)
    }

    /// `wallet_api::network_get_connected_peers`.
    pub fn network_get_connected_peers(&self) -> WalletResult<Vec<Variant>> {
        self.remote.network_get_connected_peers()
    }

    /// `wallet_api::flood_network`: broadcast `number_of_transactions`
    /// transactions with one `transfer_operation` each.
    ///
    /// The C++ sends zero-amount transfers between the null account and
    /// itself to measure throughput; that needs a signing key for the null
    /// account, so the port reports the missing setup instead.
    pub fn flood_network(
        &self,
        _prefix: &str,
        _number_of_transactions: u32,
    ) -> WalletResult<()> {
        Err(WalletError::Unsupported(
            "flood_network needs the null account's key and a broadcast API".to_string(),
        ))
    }
}
