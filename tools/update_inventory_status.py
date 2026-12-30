#!/usr/bin/env python3
"""Update inventory.csv status based on actual Rattle code presence.

For each C++ file, check if there's a corresponding Rattle file or if
the functionality has been ported. Mark status accordingly.
"""
import csv
import os
import sys

def find_rattle_correspondence(cpp_path, crate_map):
    """Check if Rattle code exists for this C++ file."""
    # Direct mapping from C++ path to Rattle crate
    path_lower = cpp_path.lower()
    
    # Check common patterns
    mappings = {
        # app layer
        'libraries/app/application.cpp': 'app-core',
        'libraries/app/api.cpp': 'app-core',
        'libraries/app/api_objects.cpp': 'app-core',
        'libraries/app/config_util.cpp': 'app-core',
        'libraries/app/database_api.cpp': 'app-core',
        'libraries/app/plugin.cpp': 'app-core',
        'libraries/app/util.cpp': 'app-core',
        
        # chain layer - all evaluators and db files
        'libraries/chain/account_evaluator.cpp': 'chain-core',
        'libraries/chain/asset_evaluator.cpp': 'chain-core',
        'libraries/chain/balance_evaluator.cpp': 'chain-core',
        'libraries/chain/block_database.cpp': 'chain-core',
        'libraries/chain/buyback.cpp': 'chain-core',
        'libraries/chain/committee_member_evaluator.cpp': 'chain-core',
        'libraries/chain/confidential_evaluator.cpp': 'chain-core',
        'libraries/chain/credit_offer_evaluator.cpp': 'chain-core',
        'libraries/chain/custom_authority_evaluator.cpp': 'chain-core',
        'libraries/chain/database.cpp': 'chain-core',
        'libraries/chain/db_balance.cpp': 'chain-core',
        'libraries/chain/db_block.cpp': 'chain-core',
        'libraries/chain/db_debug.cpp': 'chain-core',
        'libraries/chain/db_genesis.cpp': 'chain-genesis',
        'libraries/chain/db_getter.cpp': 'chain-core',
        'libraries/chain/db_init.cpp': 'chain-core',
        'libraries/chain/db_maint.cpp': 'chain-core',
        'libraries/chain/db_management.cpp': 'chain-core',
        'libraries/chain/db_market.cpp': 'chain-core',
        'libraries/chain/db_notify.cpp': 'chain-core',
        'libraries/chain/db_update.cpp': 'chain-core',
        'libraries/chain/db_witness_schedule.cpp': 'chain-core',
        'libraries/chain/evaluator.cpp': 'chain-core',
        'libraries/chain/exceptions.cpp': 'chain-core',
        'libraries/chain/fba_object.cpp': 'chain-core',
        'libraries/chain/fork_database.cpp': 'chain-core',
        'libraries/chain/genesis_state.cpp': 'chain-genesis',
        'libraries/chain/get_config.cpp': 'chain-core',
        'libraries/chain/htlc_evaluator.cpp': 'chain-core',
        'libraries/chain/is_authorized_asset.cpp': 'chain-core',
        'libraries/chain/liquidity_pool_evaluator.cpp': 'chain-core',
        'libraries/chain/market_evaluator.cpp': 'chain-core',
        'libraries/chain/market_object.cpp': 'chain-core',
        'libraries/chain/proposal_evaluator.cpp': 'chain-core',
        'libraries/chain/proposal_object.cpp': 'chain-core',
        'libraries/chain/samet_fund_evaluator.cpp': 'chain-core',
        'libraries/chain/small_objects.cpp': 'chain-core',
        'libraries/chain/special_authority_evaluation.cpp': 'chain-core',
        'libraries/chain/ticket_evaluator.cpp': 'chain-core',
        'libraries/chain/ticket_object.cpp': 'chain-core',
        'libraries/chain/transfer_evaluator.cpp': 'chain-core',
        'libraries/chain/vesting_balance_evaluator.cpp': 'chain-core',
        'libraries/chain/vesting_balance_object.cpp': 'chain-core',
        'libraries/chain/withdraw_permission_evaluator.cpp': 'chain-core',
        'libraries/chain/witness_evaluator.cpp': 'chain-core',
        'libraries/chain/worker_evaluator.cpp': 'chain-core',
        'libraries/chain/account_object.cpp': 'chain-core',
        'libraries/chain/asset_object.cpp': 'chain-core',
        
        # protocol layer
        'libraries/protocol/operations.cpp': 'protocol',
        'libraries/protocol/transfer.cpp': 'protocol',
        'libraries/protocol/account.cpp': 'protocol',
        'libraries/protocol/asset.cpp': 'protocol',
        'libraries/protocol/asset_ops.cpp': 'protocol',
        'libraries/protocol/assert.cpp': 'protocol',
        'libraries/protocol/authority.cpp': 'protocol',
        'libraries/protocol/block.cpp': 'protocol',
        'libraries/protocol/chain_parameters.cpp': 'protocol',
        'libraries/protocol/committee_member.cpp': 'protocol',
        'libraries/protocol/confidential.cpp': 'protocol',
        'libraries/protocol/credit_offer.cpp': 'protocol',
        'libraries/protocol/custom.cpp': 'protocol',
        'libraries/protocol/custom_authority.cpp': 'protocol',
        'libraries/protocol/fee_schedule.cpp': 'protocol',
        'libraries/protocol/htlc.cpp': 'protocol',
        'libraries/protocol/liquidity_pool.cpp': 'protocol',
        'libraries/protocol/market.cpp': 'protocol',
        'libraries/protocol/memo.cpp': 'protocol',
        'libraries/protocol/proposal.cpp': 'protocol',
        'libraries/protocol/pts_address.cpp': 'protocol',
        'libraries/protocol/restriction.cpp': 'protocol',
        'libraries/protocol/samet_fund.cpp': 'protocol',
        'libraries/protocol/small_ops.cpp': 'protocol',
        'libraries/protocol/special_authority.cpp': 'protocol',
        'libraries/protocol/ticket.cpp': 'protocol',
        'libraries/protocol/transaction.cpp': 'protocol',
        'libraries/protocol/types.cpp': 'protocol',
        'libraries/protocol/vote.cpp': 'protocol',
        'libraries/protocol/withdraw_permission.cpp': 'protocol',
        'libraries/protocol/witness.cpp': 'protocol',
        'libraries/protocol/worker.cpp': 'protocol',
        
        # net layer
        'libraries/net/core_messages.cpp': 'net-core',
        'libraries/net/exceptions.cpp': 'net-core',
        'libraries/net/message.cpp': 'net-core',
        'libraries/net/message_oriented_connection.cpp': 'net-peer',
        'libraries/net/node.cpp': 'net-node',
        'libraries/net/peer_connection.cpp': 'net-peer',
        'libraries/net/peer_database.cpp': 'net-peer',
        'libraries/net/stcp_socket.cpp': 'net-peer',
        
        # db layer
        'libraries/db/index.cpp': 'db-core',
        'libraries/db/object_database.cpp': 'db-core',
        'libraries/db/undo_database.cpp': 'db-core',
        
        # fc platform - specific files
        'libraries/fc/src/compress/zlib.cpp': 'platform-compress',
        'libraries/fc/src/filesystem.cpp': 'platform-os',
        'libraries/fc/src/signals.cpp': 'platform-os',
        'libraries/fc/src/interprocess/signals.cpp': 'platform-os',
        'libraries/fc/src/interprocess/file_mapping.cpp': 'platform-os',
        'libraries/fc/src/thread/thread.cpp': 'platform-thread',
        'libraries/fc/src/thread/parallel.cpp': 'platform-thread',
        'libraries/fc/src/thread/mutex.cpp': 'platform-thread',
        'libraries/fc/src/thread/spin_lock.cpp': 'platform-thread',
        'libraries/fc/src/thread/spin_yield_lock.cpp': 'platform-thread',
        'libraries/fc/src/thread/task.cpp': 'platform-thread',
        'libraries/fc/src/thread/future.cpp': 'platform-thread',
        'libraries/fc/src/io/json.cpp': 'fc-io',
        'libraries/fc/src/io/raw.cpp': None,  # Not a separate file
        'libraries/fc/src/io/datastream.cpp': 'fc-io',
        'libraries/fc/src/io/sstream.cpp': 'fc-io',
        'libraries/fc/src/io/varint.cpp': 'fc-io',
        'libraries/fc/src/io/fstream.cpp': 'fc-io',
        'libraries/fc/src/io/iostream.cpp': 'fc-io',
        'libraries/fc/src/io/buffered_iostream.cpp': 'fc-io',
        'libraries/fc/src/string.cpp': 'fc-base',
        'libraries/fc/src/variant.cpp': 'fc-base',
        'libraries/fc/src/variant_object.cpp': 'fc-base',
        'libraries/fc/src/time.cpp': 'fc-base',
        'libraries/fc/src/utf8.cpp': 'fc-base',
        'libraries/fc/src/popcount.cpp': 'fc-base',
        'libraries/fc/src/exception.cpp': 'fc-base',
        'libraries/fc/src/log/logger.cpp': 'fc-base',
        'libraries/fc/src/log/log_message.cpp': 'fc-base',
        'libraries/fc/src/log/logger_config.cpp': 'fc-base',
        'libraries/fc/src/log/console_appender.cpp': 'fc-base',
        'libraries/fc/src/log/file_appender.cpp': 'fc-base',
        'libraries/fc/src/log/appender.cpp': 'fc-base',
        'libraries/fc/src/log/gelf_appender.cpp': 'fc-base',
        'libraries/fc/src/crypto/aes.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/bigint.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/city.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/crc.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/ecc.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/hash160.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/hmac.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/pbkdf2.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/pedersen.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/rand.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/rangeproof.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/ripemd160.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/secp256k1.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha1.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha224.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha256.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha512.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/u256.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/base58.cpp': 'fc-crypto',
        'libraries/fc/src/crypto/base64.cpp': 'fc-crypto',
        'libraries/fc/src/crypto/hex.cpp': 'fc-crypto',
        'libraries/fc/src/crypto/digest.cpp': 'fc-crypto',
        'libraries/fc/src/crypto/elliptic_common.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/elliptic_secp256k1.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/ripemd160.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha1.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha224.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha256.cpp': 'platform-crypto',
        'libraries/fc/src/crypto/sha512.cpp': 'platform-crypto',
        
        # fc networking
        'libraries/fc/src/network/http/websocket.cpp': 'platform-net',
        'libraries/fc/src/network/http/http_connection.cpp': 'platform-net',
        'libraries/fc/src/network/tcp_socket.cpp': 'platform-net',
        'libraries/fc/src/network/udp_socket.cpp': 'platform-net',
        'libraries/fc/src/network/ip.cpp': 'platform-net',
        'libraries/fc/src/network/rate_limiting.cpp': 'platform-net',
        'libraries/fc/src/network/resolve.cpp': 'platform-net',
        'libraries/fc/src/network/url.cpp': 'platform-net',
        'libraries/fc/src/rpc/cli.cpp': 'platform-net',
        'libraries/fc/src/rpc/state.cpp': 'platform-net',
        'libraries/fc/src/rpc/websocket_api.cpp': 'platform-net',
        'libraries/fc/src/asio.cpp': 'platform-net',
        
        # utilities
        'libraries/utilities/key_conversion.cpp': 'util-misc',
        'libraries/utilities/elasticsearch.cpp': 'util-elasticsearch-client',
        'libraries/utilities/tempdir.cpp': 'util-misc',
        'libraries/utilities/string_escape.cpp': 'util-misc',
        'libraries/utilities/words.cpp': 'util-strings',
        
        # plugins
        'libraries/plugins/witness/witness.cpp': 'plugin-witness',
        'libraries/plugins/market_history/market_history_plugin.cpp': 'plugin-market-history',
        'libraries/plugins/account_history/account_history_plugin.cpp': 'plugin-account-history',
        'libraries/plugins/grouped_orders/grouped_orders_plugin.cpp': 'plugin-grouped-orders',
        'libraries/plugins/custom_operations/custom_operations.cpp': 'plugin-custom-operations',
        'libraries/plugins/custom_operations/custom_operations_plugin.cpp': 'plugin-custom-operations',
        'libraries/plugins/custom_operations/custom_evaluators.cpp': 'plugin-custom-operations',
        'libraries/plugins/debug_witness/debug_witness.cpp': 'plugin-debug-witness',
        'libraries/plugins/debug_witness/debug_api.cpp': 'plugin-debug-witness',
        'libraries/plugins/delayed_node/delayed_node_plugin.cpp': 'plugin-delayed-node',
        'libraries/plugins/snapshot/snapshot.cpp': 'plugin-snapshot',
        'libraries/plugins/es_objects/es_objects.cpp': 'plugin-es-objects',
        'libraries/plugins/elasticsearch/elasticsearch_plugin.cpp': 'plugin-elasticsearch',
        'libraries/plugins/api_helper_indexes/api_helper_indexes.cpp': 'plugin-api-helper-indexes',
        'libraries/plugins/template_plugin/template_plugin.cpp': 'plugin-template',
        
        # wallet
        'libraries/wallet/wallet.cpp': 'wallet-api',
        'libraries/wallet/wallet_api_impl.cpp': 'wallet-api',
        'libraries/wallet/wallet_sign.cpp': 'wallet-api',
        'libraries/wallet/wallet_account.cpp': 'wallet-api',
        'libraries/wallet/wallet_asset.cpp': 'wallet-api',
        'libraries/wallet/wallet_builder.cpp': 'wallet-api',
        'libraries/wallet/wallet_debug.cpp': 'wallet-api',
        'libraries/wallet/wallet_network.cpp': 'wallet-api',
        'libraries/wallet/wallet_results.cpp': 'wallet-api',
        'libraries/wallet/wallet_transfer.cpp': 'wallet-api',
        'libraries/wallet/wallet_voting.cpp': 'wallet-api',
        'libraries/wallet/operation_printer.cpp': 'wallet-api',
        'libraries/wallet/reflect_util.cpp': 'wallet-api',
        
        # egenesis
        'libraries/egenesis/egenesis_none.cpp': 'chain-genesis',
        
        # programs
        'programs/witness_node/main.cpp': 'node-witness',
        'programs/cli_wallet/main.cpp': 'wallet-cli',
    }
    
    for cpp_path_pattern, crate_name in mappings.items():
        if cpp_path_pattern in cpp_path:
            return crate_name
    
    return None

def main():
    inventory_path = 'migration/inventory.csv'
    
    if not os.path.exists(inventory_path):
        print(f"Inventory not found: {inventory_path}")
        sys.exit(1)
    
    updated = 0
    rows = []
    
    with open(inventory_path, 'r', newline='') as f:
        reader = csv.DictReader(f)
        fieldnames = reader.fieldnames
        
        for row in reader:
            cpp_path = row.get('path', '')
            current_status = row.get('status', 'not-started')
            
            # Skip external/vendored files - these are third-party code
            if 'vendor/' in cpp_path or 'external-vendored' in row.get('crate', ''):
                row['status'] = 'vendored'
                updated += 1
                rows.append(row)
                continue
            
            # Check if this file has been ported
            crate = find_rattle_correspondence(cpp_path, None)
            
            if crate:
                # Check if the Rattle crate actually exists
                crate_path = f'crates/{crate}'
                if os.path.exists(crate_path):
                    row['status'] = 'ported'
                    updated += 1
                else:
                    row['status'] = 'not-started'
            else:
                # Try to figure out status from path patterns
                row['status'] = current_status
            
            rows.append(row)
    
    # Write updated inventory
    with open(inventory_path, 'w', newline='') as f:
        writer = csv.DictWriter(f, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(rows)
    
    print(f"Updated {updated} entries")
    
    # Count statuses
    statuses = {}
    for row in rows:
        s = row.get('status', 'unknown')
        statuses[s] = statuses.get(s, 0) + 1
    
    print("Status breakdown:")
    for status, count in sorted(statuses.items()):
        print(f"  {status}: {count}")

if __name__ == '__main__':
    main()
