//! Documentation of the wallet API methods.
//!
//! Ports `api_documentation.hpp` and `api_documentation_standin.cpp`. The C++
//! builds the table by visiting the registered `wallet_api` members and
//! printing their signatures; Rattle has no reflection, so the table is
//! written out. `wallet_api::help()` lists the brief entries sorted by name
//! and `wallet_api::gethelp()` returns one detailed entry.

use crate::error::{WalletError, WalletResult};
use crate::remote::RemoteNode;
use crate::wallet::WalletApi;

/// The documentation of one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandInfo {
    /// The method name.
    pub name: &'static str,
    /// The one-line signature, as `api_documentation` generates it.
    pub brief: &'static str,
    /// The longer description.
    pub detailed: &'static str,
}

macro_rules! command_table {
    ($(($name:literal, $brief:literal, $detailed:literal)),* $(,)?) => {
        /// Every command the shell dispatches, with its help text.
        pub const COMMANDS: &[CommandInfo] = &[
            $(CommandInfo { name: $name, brief: $brief, detailed: $detailed }),*
        ];
    };
}

command_table! {
    ("about", "fc::variant_object about()", "Returns info such as client version, git version of graphene/fc, version of boost, openssl."),
    ("account_store_map", "signed_transaction account_store_map(string account, string catalog, bool is_to_remove, flat_map<string, optional<string>> key_values, bool broadcast)", "Manage an account's storage map through the custom operations plugin."),
    ("add_operation_to_builder_transaction", "void add_operation_to_builder_transaction(transaction_handle_type transaction_handle, operation op)", "Add an operation to a builder transaction."),
    ("add_transaction_signature", "signed_transaction add_transaction_signature(signed_transaction tx, bool broadcast)", "Add the wallet's signatures to a transaction."),
    ("approve_proposal", "signed_transaction approve_proposal(string fee_paying_account, string proposal_id, approval_delta delta, bool broadcast)", "Approve or disapprove a proposal."),
    ("begin_builder_transaction", "transaction_handle_type begin_builder_transaction()", "Start a new builder transaction and return its handle."),
    ("bid_collateral", "signed_transaction bid_collateral(string bidder, string debt_amount, string debt_symbol_or_id, string additional_collateral, bool broadcast)", "Create or update a collateral bid on a globally settled asset."),
    ("borrow_asset_ext", "signed_transaction borrow_asset_ext(string seller_name, string amount_to_borrow, string asset_symbol, string amount_of_collateral, call_order_update_operation::extensions_type extensions, bool broadcast)", "Borrow a market-issued asset with collateral."),
    ("broadcast_transaction", "pair<transaction_id_type,signed_transaction> broadcast_transaction(signed_transaction tx)", "Broadcast a signed transaction."),
    ("cancel_order", "signed_transaction cancel_order(limit_order_id_type order_id, bool broadcast)", "Cancel a limit order."),
    ("claim_asset_fee_pool", "signed_transaction claim_asset_fee_pool(string symbol_or_id, string amount, bool broadcast)", "Claim funds from an asset's fee pool."),
    ("copy_wallet_file", "bool copy_wallet_file(string destination_filename)", "Back up the wallet file beside destination_filename."),
    ("create_account_with_brain_key", "signed_transaction create_account_with_brain_key(string brain_key, string account_name, string registrar_account, string referrer_account, bool broadcast)", "Register an account from a brain key."),
    ("create_asset", "signed_transaction create_asset(string issuer, string symbol, uint8_t precision, asset_options common, optional<bitasset_options> bitasset_opts, bool broadcast)", "Creates a new user-issued or market-issued asset."),
    ("create_committee_member", "signed_transaction create_committee_member(string owner_account, string url, bool broadcast)", "Create a committee member."),
    ("create_witness", "signed_transaction create_witness(string owner_account, string url, bool broadcast)", "Create a witness."),
    ("dbg_generate_blocks", "void dbg_generate_blocks(string debug_wif_key, uint32_t count)", "Generate blocks with the debug API."),
    ("dbg_make_mia", "void dbg_make_mia(string creator, string symbol)", "Create a market-issued asset with the debug API."),
    ("dbg_make_uia", "void dbg_make_uia(string creator, string symbol)", "Create a user-issued asset with the debug API."),
    ("dbg_push_blocks", "void dbg_push_blocks(string src_filename, uint32_t count)", "Push blocks from a file with the debug API."),
    ("dbg_stream_json_objects", "void dbg_stream_json_objects(string filename)", "Stream JSON objects through the debug API."),
    ("dbg_update_object", "void dbg_update_object(fc::variant_object update)", "Update an object with the debug API."),
    ("derive_owner_keys_from_brain_key", "vector<brain_key_info> derive_owner_keys_from_brain_key(string brain_key, uint32_t number_of_desired_keys)", "Derive possible owner keys from a brain key."),
    ("dump_private_keys", "map<public_key_type, string> dump_private_keys()", "Dump the wallet's private keys as WIF strings."),
    ("encrypt_keys", "void encrypt_keys()", "Encrypt the keys into the wallet file."),
    ("get_account", "account_object get_account(string account_name_or_id)", "Get an account by name or id."),
    ("get_account_count", "uint64_t get_account_count()", "Get the number of accounts on the chain."),
    ("get_account_history", "vector<operation_detail> get_account_history(string account_name_or_id, uint32_t limit)", "Get the most recent operations on an account."),
    ("get_account_id", "account_id_type get_account_id(string account_name_or_id)", "Get an account id by name or id."),
    ("get_account_limit_orders", "vector<limit_order_object> get_account_limit_orders(string name_or_id, string base, string quote, uint32_t limit, optional<limit_order_id_type> ostart_id, optional<price> ostart_price)", "Get an account's limit orders in a market."),
    ("get_asset", "extended_asset_object get_asset(string asset_symbol_or_id)", "Get an asset by symbol or id."),
    ("get_asset_count", "uint64_t get_asset_count()", "Get the number of assets on the chain."),
    ("get_asset_id", "asset_id_type get_asset_id(string asset_symbol_or_id)", "Get an asset id by symbol or id."),
    ("get_bitasset_data", "asset_bitasset_data_object get_bitasset_data(string asset_symbol_or_id)", "Get a market-issued asset's bitasset data."),
    ("get_blind_accounts", "map<string, public_key_type> get_blind_accounts()", "Get every labeled key."),
    ("get_blind_balances", "vector<asset> get_blind_balances(string key_or_label)", "Get the balances of a blinded account."),
    ("get_block", "optional<signed_block_with_info> get_block(uint32_t num)", "Get a block by height."),
    ("get_call_orders", "vector<call_order_object> get_call_orders(string asset_symbol_or_id, uint32_t limit)", "Get call orders of an asset."),
    ("get_chain_properties", "chain_property_object get_chain_properties()", "Get the chain properties."),
    ("get_collateral_bids", "vector<collateral_bid_object> get_collateral_bids(string asset_symbol_or_id, uint32_t limit, uint32_t start)", "Get collateral bids of an asset."),
    ("get_dynamic_global_properties", "dynamic_global_property_object get_dynamic_global_properties()", "Get the dynamic global properties."),
    ("get_full_account", "full_account get_full_account(string name_or_id)", "Get an account with its balances and orders."),
    ("get_global_properties", "global_property_object get_global_properties()", "Get the global properties."),
    ("get_key_label", "string get_key_label(public_key_type key)", "Get a key's label."),
    ("get_key_references", "vector<flat_set<account_id_type>> get_key_references(vector<public_key_type> keys)", "Find the accounts that reference keys."),
    ("get_limit_orders", "vector<limit_order_object> get_limit_orders(string a, string b, uint32_t limit)", "Get the limit orders of a market."),
    ("get_market_history", "vector<bucket_object> get_market_history(string symbol1, string symbol2, uint32_t bucket, fc::time_point_sec start, fc::time_point_sec end)", "Get market history buckets."),
    ("get_my_blind_accounts", "map<string, public_key_type> get_my_blind_accounts()", "Get the labeled keys this wallet holds."),
    ("get_object", "variant get_object(object_id_type id)", "Get any chain object by id."),
    ("get_order_book", "order_book get_order_book(string base, string quote, uint32_t limit)", "Get a market's order book."),
    ("get_private_key", "string get_private_key(public_key_type pubkey)", "Get a private key as WIF."),
    ("get_prototype_operation", "operation get_prototype_operation(string operation_type)", "Get a default operation by type name."),
    ("get_public_key", "public_key_type get_public_key(string label)", "Resolve a key or label."),
    ("get_relative_account_history", "vector<operation_detail> get_relative_account_history(string name, uint32_t stop, uint32_t limit, uint32_t start)", "Get an account's history relative to the head block."),
    ("get_settle_orders", "vector<force_settlement_object> get_settle_orders(string asset_symbol_or_id, uint32_t limit)", "Get force settlement orders of an asset."),
    ("get_transaction_id", "transaction_id_type get_transaction_id(signed_transaction trx)", "Get a transaction's id."),
    ("get_transaction_signers", "flat_set<public_key_type> get_transaction_signers(signed_transaction tx)", "Get the keys that signed a transaction."),
    ("get_wallet_filename", "string get_wallet_filename()", "Get the wallet file name."),
    ("gethelp", "string gethelp(string method)", "Get help about one method."),
    ("global_settle_asset", "signed_transaction global_settle_asset(string symbol_or_id, price settle_price, bool broadcast)", "Force a global settlement of a market-issued asset."),
    ("help", "string help()", "List the available commands."),
    ("htlc_create", "signed_transaction htlc_create(string source, string destination, string amount, string asset_symbol, string hash_algorithm, string preimage_hash, uint32_t preimage_size, uint32_t claim_period_seconds, string memo, bool broadcast)", "Create a hash time-locked contract."),
    ("htlc_extend", "signed_transaction htlc_extend(htlc_id_type htlc_id, string issuer, uint32_t seconds_to_add, bool broadcast)", "Extend an HTLC's claim period."),
    ("htlc_redeem", "signed_transaction htlc_redeem(htlc_id_type htlc_id, string issuer, string preimage, bool broadcast)", "Redeem an HTLC."),
    ("import_accounts", "map<string, bool> import_accounts(string filename, string password)", "Import keys from an exported key file."),
    ("import_balance", "vector<signed_transaction> import_balance(string account_name_or_id, vector<string> wif_keys, bool broadcast)", "Claim all balances controlled by wif_keys and deposit them into the given account."),
    ("import_key", "bool import_key(string account_name_or_id, string wif_key)", "Import a private key into the wallet."),
    ("info", "variant info()", "Get runtime info about the blockchain."),
    ("is_locked", "bool is_locked()", "Whether the wallet is locked."),
    ("is_new", "bool is_new()", "Whether the wallet has no password yet."),
    ("is_public_key_registered", "bool is_public_key_registered(string public_key)", "Whether a public key is known on the chain."),
    ("issue_asset", "signed_transaction issue_asset(string to_account, string amount, string symbol, string memo, bool broadcast)", "Issue an asset."),
    ("list_account_balances", "vector<asset> list_account_balances(string account_name_or_id)", "List an account's balances."),
    ("list_accounts", "map<string, account_id_type> list_accounts(string lowerbound, uint32_t limit)", "List accounts by name."),
    ("list_assets", "vector<extended_asset_object> list_assets(string lowerbound, uint32_t limit)", "List assets by symbol."),
    ("list_my_accounts", "vector<account_object> list_my_accounts()", "List the accounts this wallet knows."),
    ("load_wallet_file", "bool load_wallet_file(string wallet_filename)", "Load a wallet file."),
    ("lock", "void lock()", "Lock the wallet."),
    ("network_add_nodes", "void network_add_nodes(vector<string> nodes)", "Add network nodes."),
    ("network_get_connected_peers", "vector<variant> network_get_connected_peers()", "Get the connected peers."),
    ("normalize_brain_key", "string normalize_brain_key(string s)", "Normalize a brain key's whitespace and case."),
    ("preview_builder_transaction", "transaction preview_builder_transaction(transaction_handle_type handle)", "Preview a builder transaction."),
    ("propose_builder_transaction", "signed_transaction propose_builder_transaction(transaction_handle_type handle, time_point_sec expiration, uint32_t review_period_seconds, bool broadcast)", "Propose a builder transaction as 1.2.0."),
    ("propose_builder_transaction2", "signed_transaction propose_builder_transaction2(transaction_handle_type handle, string account_name_or_id, time_point_sec expiration, uint32_t review_period_seconds, bool broadcast)", "Propose a builder transaction as an account."),
    ("propose_fee_change", "signed_transaction propose_fee_change(string proposing_account, time_point_sec expiration_time, variant_object changed_values, bool broadcast)", "Propose a change to the fee schedule."),
    ("propose_parameter_change", "signed_transaction propose_parameter_change(string proposing_account, time_point_sec expiration_time, variant_object changed_values, bool broadcast)", "Propose a change to the chain parameters."),
    ("publish_asset_feed", "signed_transaction publish_asset_feed(string publishing_account, string symbol_or_id, price_feed feed, bool broadcast)", "Publishes a price feed for a market-issued asset."),
    ("quit", "void quit()", "Exit the wallet."),
    ("read_memo", "string read_memo(memo_data memo)", "Decrypt a memo."),
    ("register_account", "signed_transaction register_account(string name, public_key_type owner, public_key_type active, string registrar_account, string referrer_account, uint32_t referrer_percent, bool broadcast)", "Register an account."),
    ("remove_builder_transaction", "void remove_builder_transaction(transaction_handle_type handle)", "Forget a builder transaction."),
    ("replace_operation_in_builder_transaction", "void replace_operation_in_builder_transaction(transaction_handle_type handle, uint32_t operation_index, operation new_op)", "Replace one operation of a builder transaction."),
    ("save_wallet_file", "void save_wallet_file(string wallet_filename)", "Save the wallet to a file."),
    ("sell_asset", "signed_transaction sell_asset(string seller_account, string amount_to_sell, string symbol_to_sell, string min_to_receive, string symbol_to_receive, uint32_t timeout_sec, bool fill_or_kill, bool broadcast)", "Create a limit order."),
    ("set_desired_witness_and_committee_member_count", "signed_transaction set_desired_witness_and_committee_member_count(string account_to_modify, uint16_t desired_number_of_witnesses, uint16_t desired_number_of_committee_members, bool broadcast)", "Set how many witnesses and committee members the account wants appointed; it must vote for at least that many."),
    ("set_fees_on_builder_transaction", "asset set_fees_on_builder_transaction(transaction_handle_type handle, string fee_asset)", "Fill a builder transaction's fees."),
    ("set_key_label", "bool set_key_label(public_key_type key, string label)", "Label a key."),
    ("set_password", "void set_password(string password)", "Set the wallet's password."),
    ("set_voting_proxy", "signed_transaction set_voting_proxy(string account_to_modify, optional<string> voting_account, bool broadcast)", "Set the voting proxy of an account, or null to vote its own stake."),
    ("set_wallet_filename", "void set_wallet_filename(string wallet_filename)", "Set the wallet file name."),
    ("sign_builder_transaction", "signed_transaction sign_builder_transaction(transaction_handle_type transaction_handle, bool broadcast)", "Sign a builder transaction."),
    ("sign_builder_transaction2", "signed_transaction sign_builder_transaction2(transaction_handle_type transaction_handle, vector<public_key_type> signing_keys, bool broadcast)", "Sign a builder transaction with explicit keys."),
    ("sign_memo", "memo_data sign_memo(string from, string to, string memo)", "Encrypt a memo."),
    ("sign_message", "signed_message sign_message(string signer, string message)", "Sign a message with an account's memo key."),
    ("sign_transaction", "signed_transaction sign_transaction(signed_transaction tx, bool broadcast)", "Sign a transaction with the wallet's keys."),
    ("sign_transaction2", "signed_transaction sign_transaction2(signed_transaction tx, vector<public_key_type> signing_keys, bool broadcast)", "Sign a transaction with explicit keys."),
    ("suggest_brain_key", "brain_key_info suggest_brain_key()", "Suggest a safe brain key."),
    ("transfer", "signed_transaction transfer(string from, string to, string amount, string asset_symbol, string memo, bool broadcast)", "Transfer an asset."),
    ("unlock", "void unlock(string password)", "Unlock the wallet."),
    ("update_asset", "signed_transaction update_asset(string symbol_or_id, optional<string> new_issuer, asset_options new_options, bool broadcast)", "Update the core options of an asset."),
    ("update_asset_feed_producers", "signed_transaction update_asset_feed_producers(string symbol_or_id, flat_set<string> new_feed_producers, bool broadcast)", "Update the feed producers of a market-issued asset."),
    ("update_asset_issuer", "signed_transaction update_asset_issuer(string symbol_or_id, string new_issuer, bool broadcast)", "Update the issuer of an asset."),
    ("update_bitasset", "signed_transaction update_bitasset(string symbol_or_id, bitasset_options new_options, bool broadcast)", "Update the options specific to a BitAsset."),
    ("upgrade_account", "signed_transaction upgrade_account(string name, bool broadcast)", "Upgrade an account to lifetime member."),
    ("verify_encapsulated_message", "bool verify_encapsulated_message(string message)", "Verify a signed message in its encapsulated form."),
    ("verify_signed_message", "bool verify_signed_message(signed_message message)", "Verify a signed message."),
    ("vote_for_committee_member", "signed_transaction vote_for_committee_member(string voting_account, string committee_member, bool approve, bool broadcast)", "Add or remove a committee member from an account's votes."),
    ("vote_for_witness", "signed_transaction vote_for_witness(string voting_account, string witness, bool approve, bool broadcast)", "Add or remove a witness from an account's votes."),
    ("whitelist_account", "signed_transaction whitelist_account(string authorizing_account, string account_to_list, account_whitelist_operation::account_listing new_listing_status, bool broadcast)", "Change an account's white/black listing."),
    ("withdraw_vesting", "signed_transaction withdraw_vesting(string witness_name, string amount, string asset_symbol, bool broadcast)", "Withdraw a vesting balance."),
    ("import_account_keys", "bool import_account_keys(string filename, string password, string src_account_name, string dest_account_name)", "Import one account's keys from an exported key file."),
    ("borrow_asset", "signed_transaction borrow_asset(string seller_name, string amount_to_borrow, string asset_symbol, string amount_of_collateral, bool broadcast)", "Borrow a market-issued asset with collateral."),
    ("transfer2", "pair<transaction_id_type,signed_transaction> transfer2(string from, string to, string amount, string asset_symbol_or_id, string memo)", "Transfer an asset and broadcast it."),
    ("get_htlc", "optional<variant> get_htlc(htlc_id_type id)", "Get an HTLC object."),
    ("get_asset_name", "string get_asset_name(string symbol_or_id)", "Get an asset's name."),
    ("get_asset_symbol", "string get_asset_symbol(string symbol_or_id)", "Get an asset's symbol."),
    ("fund_asset_fee_pool", "signed_transaction fund_asset_fee_pool(string from, string symbol, string amount, bool broadcast)", "Fund an asset's fee pool."),
    ("reserve_asset", "signed_transaction reserve_asset(string from, string amount, string symbol, bool broadcast)", "Reserve an asset amount."),
    ("settle_asset", "signed_transaction settle_asset(string account_to_settle, string amount_to_settle, string symbol, bool broadcast)", "Force-settle a market-issued asset."),
    ("get_witness", "witness_object get_witness(string owner_account)", "Get a witness by id or owner account."),
    ("get_committee_member", "committee_member_object get_committee_member(string owner_account)", "Get a committee member by id or owner account."),
    ("list_witnesses", "map<string, witness_id_type> list_witnesses(string lowerbound, uint32_t limit)", "List witnesses by account name."),
    ("list_committee_members", "map<string, committee_member_id_type> list_committee_members(string lowerbound, uint32_t limit)", "List committee members by account name."),
    ("update_witness", "signed_transaction update_witness(string witness_name, string url, string block_signing_key, bool broadcast)", "Update a witness."),
    ("create_worker", "signed_transaction create_worker(string owner_account, time_point_sec work_begin_date, time_point_sec work_end_date, share_type daily_pay, string name, string url, variant worker_settings, bool broadcast)", "Create a worker proposal."),
    ("update_worker_votes", "signed_transaction update_worker_votes(string account, worker_vote_delta delta, bool broadcast)", "Update worker votes."),
    ("get_vesting_balances", "vector<vesting_balance_object_with_info> get_vesting_balances(string account_name)", "List an account's vesting balances."),
    ("get_account_name", "string get_account_name(string account_name_or_id)", "Get an account's name."),
    ("get_account_history_by_operations", "account_history_operation_detail get_account_history_by_operations(string account_name_or_id, flat_set<uint16_t> operation_types, uint32_t start, uint32_t limit)", "Get account history filtered by operation types."),
    ("serialize_transaction", "string serialize_transaction(signed_transaction tx)", "Serialize a transaction as hex."),
    ("flood_network", "void flood_network(string prefix, uint32_t number_of_transactions)", "Flood the network with test transactions."),
    ("verify_message", "bool verify_message(string message, string account, int32_t block, string msg_time, compact_signature sig)", "Verify a message signature."),
    ("create_blind_account", "public_key_type create_blind_account(string label, string brain_key)", "Create a labeled blind account."),
    ("transfer_to_blind", "blind_confirmation transfer_to_blind(string from_account_name_or_id, string asset_symbol_or_id, vector<pair<string, string>> to_amounts, bool broadcast)", "Transfer public funds to blind balances."),
    ("transfer_from_blind", "blind_confirmation transfer_from_blind(string from_blind_account_key_or_label, string to_account_name_or_id, string amount, string asset_symbol_or_id, bool broadcast)", "Transfer blind funds to a public account."),
    ("blind_transfer", "blind_confirmation blind_transfer(string from_key_or_label, string to_key_or_label, string amount, string symbol_or_id, bool broadcast)", "Transfer between blind accounts."),
    ("blind_history", "vector<blind_receipt> blind_history(string key_or_account)", "Get blind receipts for a key or account."),
    ("receive_blind_transfer", "blind_receipt receive_blind_transfer(string confirmation_receipt, string opt_from, string opt_memo)", "Confirm and record a blind transfer receipt."),
    ("get_account_storage", "vector<account_storage_object> get_account_storage(string account, string catalog)", "Read custom-operations account storage."),
}

impl<R: RemoteNode> WalletApi<R> {
    /// `wallet_api::help`: every method's brief description, sorted by name.
    pub fn help(&self) -> String {
        let mut entries: Vec<&CommandInfo> = COMMANDS.iter().collect();
        entries.sort_by(|a, b| a.name.cmp(b.name));
        let mut text = String::new();
        for entry in entries {
            text.push_str(entry.brief);
            text.push('\n');
        }
        text
    }

    /// `wallet_api::gethelp`: one method's detailed description plus the
    /// handwritten usage examples that the C++ adds for a few methods.
    ///
    /// An unknown method is not an error: the C++ prints "No help defined".
    pub fn gethelp(&self, method: &str) -> WalletResult<String> {
        let detailed = COMMANDS
            .iter()
            .find(|entry| entry.name == method)
            .map(|entry| entry.detailed)
            .unwrap_or("");
        let mut text = String::from("\n");
        if !detailed.is_empty() {
            text.push_str(detailed);
            text.push('\n');
        }
        if let Some(usage) = usage_examples(method) {
            text.push_str(&usage);
        } else if detailed.is_empty() {
            text.push_str(&format!("No help defined for method {method}\n"));
        }
        Ok(text)
    }
}

/// The `usage:` blocks that `wallet_api::gethelp` appends, copied verbatim
/// from `libraries/wallet/wallet.cpp`.
pub fn usage_examples(method: &str) -> Option<String> {
    let text = match method {
        "import_key" => concat!(
            "usage: import_key ACCOUNT_NAME_OR_ID  WIF_PRIVATE_KEY\n\n",
            "example: import_key \"1.3.11\" 5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3\n",
            "example: import_key \"usera\" 5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3\n",
        )
        .to_string(),
        "transfer" => concat!(
            "usage: transfer FROM TO AMOUNT SYMBOL \"memo\" BROADCAST\n\n",
            "example: transfer \"1.3.11\" \"1.3.4\" 1000.03 CORE \"memo\" true\n",
            "example: transfer \"usera\" \"userb\" 1000.123 CORE \"memo\" true\n",
        )
        .to_string(),
        "create_account_with_brain_key" => concat!(
            "usage: create_account_with_brain_key BRAIN_KEY ACCOUNT_NAME REGISTRAR REFERRER BROADCAST\n\n",
            "example: create_account_with_brain_key \"my really long brain key\" \"newaccount\" \"1.3.11\" \"1.3.11\" true\n",
            "example: create_account_with_brain_key \"my really long brain key\" \"newaccount\" \"someaccount\" \"otheraccount\" true\n",
            "\n",
            "This method should be used if you would like the wallet to generate new keys derived from the brain key.\n",
            "The BRAIN_KEY will be used as the owner key, and the active key will be derived from the BRAIN_KEY.  Use\n",
            "register_account if you already know the keys you know the public keys that you would like to register.\n",
        )
        .to_string(),
        "register_account" => concat!(
            "usage: register_account ACCOUNT_NAME OWNER_PUBLIC_KEY ACTIVE_PUBLIC_KEY REGISTRAR REFERRER REFERRER_PERCENT BROADCAST\n\n",
            "example: register_account \"newaccount\" \"CORE6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV\" \"CORE6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV\" \"1.3.11\" \"1.3.11\" 50 true\n",
            "\n",
            "Use this method to register an account for which you do not know the private keys.",
        )
        .to_string(),
        "create_asset" => {
            let options = fc_io::json::to_pretty_string_of(
                &protocol::asset::asset_ops::AssetOptions::default(),
                fc_base::variant::OutputFormatting::StringifyLargeIntsAndDoubles,
                fc_base::variant::DEFAULT_MAX_RECURSION_DEPTH,
            )
            .unwrap_or_else(|_| "{}".to_string());
            let bitasset_options = fc_io::json::to_pretty_string_of(
                &protocol::asset::asset_ops::BitassetOptions::default(),
                fc_base::variant::OutputFormatting::StringifyLargeIntsAndDoubles,
                fc_base::variant::DEFAULT_MAX_RECURSION_DEPTH,
            )
            .unwrap_or_else(|_| "{}".to_string());
            format!(
                "usage: ISSUER SYMBOL PRECISION_DIGITS OPTIONS BITASSET_OPTIONS BROADCAST\n\n\
                 PRECISION_DIGITS: the number of digits after the decimal point\n\n\
                 Example value of OPTIONS: \n{options}\n\
                 Example value of BITASSET_OPTIONS: \n{bitasset_options}\n\
                 BITASSET_OPTIONS may be null\n"
            )
        }
        _ => return None,
    };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_examples_match_the_cpp() {
        let import = usage_examples("import_key").unwrap();
        assert!(import.starts_with("usage: import_key"));
        assert!(import.contains("5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3"));
        assert!(usage_examples("transfer").unwrap().starts_with("usage: transfer"));
        assert!(usage_examples("create_account_with_brain_key")
            .unwrap()
            .contains("usage:"));
        assert!(usage_examples("register_account").unwrap().contains("usage:"));
        let create = usage_examples("create_asset").unwrap();
        assert!(create.contains("PRECISION_DIGITS"));
        assert!(create.contains("Example value of OPTIONS:"));
        assert!(usage_examples("unknown_method").is_none());
    }

    #[test]
    fn every_command_has_help_and_the_table_is_unique() {        use std::collections::BTreeSet;
        let mut names = BTreeSet::new();
        for entry in COMMANDS {
            assert!(names.insert(entry.name), "duplicate {}", entry.name);
            assert!(!entry.brief.is_empty());
            assert!(!entry.detailed.is_empty());
        }
        assert!(COMMANDS.iter().any(|entry| entry.name == "transfer"));
    }
}
