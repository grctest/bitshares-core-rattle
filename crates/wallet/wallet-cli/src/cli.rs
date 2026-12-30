//! The interactive `cli_wallet` shell.
//!
//! Ports the `fc::rpc::cli` half of `main.cpp` and dispatches commands to the
//! wallet API. Command lines are tokenized like Boost's
//! `escaped_list_separator` (whitespace separates, `"`/`'` quote, `\`
//! escapes), and arguments are converted to each method's parameter types the
//! way `fc::variant::as<T>` does on the RPC boundary.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, Write};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use fc_base::exception::LogLevel;
use fc_base::log::console_appender::{Color, ConsoleAppenderConfig, LevelColor};
use fc_base::log::file_appender::FileAppenderConfig;
use fc_base::log::logger_config::{configure_logging, AppenderConfig, LoggerConfig, LoggingConfig};
use fc_base::optional::Optional;
use fc_base::variant::{FromVariant, OutputFormatting, ToVariant, Variant};
use protocol::asset::asset::{Price as AssetPrice, PriceFeed};
use protocol::asset::asset_ops::{AssetOptions, BitassetOptions};
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;
use protocol::ops::common::TimePointSec;
use protocol::ops::memo::MemoData;
use protocol::types::public_key::PublicKeyType;
use wallet_api::api::{ApprovalDelta, WorkerVoteDelta};
use wallet_api::error::{WalletError, WalletResult};
use wallet_api::objects::MAX_DEPTH;
use wallet_api::remote::RemoteNode;
use wallet_api::results::format_result;
use wallet_api::time::parse_iso_time;
use wallet_api::wallet::WalletApi;
use wallet_api::wallet_data::{load_wallet_data, SignedMessage, WalletData};

use crate::options::{self, CliOptions};

/// The prompt of a wallet that has no password yet.
pub const PROMPT_NEW: &str = "new >>> ";
/// The prompt of a locked wallet.
pub const PROMPT_LOCKED: &str = "locked >>> ";
/// The prompt of an unlocked wallet.
pub const PROMPT_UNLOCKED: &str = "unlocked >>> ";

/// One command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliCommand {
    /// The method name.
    pub name: String,
    /// Its arguments, as text.
    pub args: Vec<String>,
}

/// Split a line into tokens like Boost's `escaped_list_separator`.
pub fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(character) = chars.next() {
        if let Some(opening) = quote {
            if character == opening {
                quote = None;
            } else if character == '\\' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else {
                current.push(character);
            }
        } else {
            match character {
                '"' | '\'' => {
                    quote = Some(character);
                    has_token = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        has_token = true;
                    }
                }
                ' ' | '\t' | '\r' | '\n' => {
                    if has_token {
                        tokens.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                }
                other => {
                    current.push(other);
                    has_token = true;
                }
            }
        }
    }
    if has_token {
        tokens.push(current);
    }
    tokens
}

/// Parse a command line; `None` for an empty line.
pub fn parse_command(line: &str) -> Option<CliCommand> {
    let mut tokens = tokenize(line);
    if tokens.is_empty() {
        return None;
    }
    let name = tokens.remove(0);
    Some(CliCommand { name, args: tokens })
}


/// The command shell around a wallet.
pub struct WalletCli<R: RemoteNode> {
    /// The wallet the commands operate on.
    pub wallet: WalletApi<R>,
    rpc_mode: Cell<bool>,
    rpc_result: RefCell<Option<Variant>>,
}

impl<R: RemoteNode> WalletCli<R> {
    /// A shell for `wallet`.
    pub fn new(wallet: WalletApi<R>) -> Self {
        WalletCli {
            wallet,
            rpc_mode: Cell::new(false),
            rpc_result: RefCell::new(None),
        }
    }

    /// The prompt for the wallet's state.
    pub fn prompt(&self) -> &'static str {
        if self.wallet.is_new() {
            PROMPT_NEW
        } else if self.wallet.is_locked() {
            PROMPT_LOCKED
        } else {
            PROMPT_UNLOCKED
        }
    }

    /// The output of the `help` command, from the wallet's documentation.
    pub fn help(&self) -> String {
        self.wallet.help()
    }

    /// The output of the `gethelp` command.
    pub fn gethelp(&self, method: &str) -> WalletResult<String> {
        self.wallet.gethelp(method)
    }

    /// Run one command line. An empty line returns an empty string.
    ///
    /// Block-applied callbacks received during remote calls set the wallet's
    /// resync flag; this drains it before and after each command.
    pub fn execute(&mut self, line: &str) -> WalletResult<String> {
        self.wallet.poll_block_applied()?;
        let result = self.execute_command(line);
        self.wallet.poll_block_applied()?;
        result
    }

    /// Run one command with already-parsed JSON arguments and return the raw
    /// result value rather than its CLI rendering. The wallet's JSON-RPC
    /// server uses this so every shell command is also an RPC method.
    pub fn execute_rpc(&mut self, method: &str, params: &[Variant]) -> WalletResult<Variant> {
        self.wallet.poll_block_applied()?;
        let args = rpc_arguments(method, params)?;
        let previous = self.rpc_mode.replace(true);
        self.rpc_result.replace(None);
        let result = self.execute_parsed(CliCommand {
            name: method.to_string(),
            args,
        });
        self.rpc_mode.set(previous);
        let value = self.rpc_result.borrow_mut().take().unwrap_or(Variant::Null);
        result?;
        self.wallet.poll_block_applied()?;
        Ok(value)
    }

    fn execute_command(&mut self, line: &str) -> WalletResult<String> {
        let command = match parse_command(line) {
            Some(command) => command,
            None => return Ok(String::new()),
        };
        self.execute_parsed(command)
    }

    fn execute_parsed(&mut self, command: CliCommand) -> WalletResult<String> {
        let args = &command.args;
        match command.name.as_str() {
            "help" => {
                let text = self.help();
                self.render("help", &text)
            }
            "gethelp" => {
                let text = self.gethelp(arg(args, 0, "method")?)?;
                self.render("gethelp", &text)
            }
            "quit" => {
                self.wallet.quit()?;
                Ok(String::new())
            }
            "set_password" => {
                self.wallet.set_password(arg(args, 0, "password")?)?;
                Ok(String::new())
            }
            "unlock" => {
                self.wallet.unlock(arg(args, 0, "password")?)?;
                Ok(String::new())
            }
            "lock" => {
                self.wallet.lock()?;
                Ok(String::new())
            }
            "is_new" => self.render("is_new", &self.wallet.is_new()),
            "is_locked" => self.render("is_locked", &self.wallet.is_locked()),
            "import_key" => {
                let result = self.wallet.import_key_and_save(
                    arg(args, 0, "account")?,
                    arg(args, 1, "wif_key")?,
                )?;
                self.render("import_key", &result)
            }
            "import_accounts" => {
                let result = self
                    .wallet
                    .import_accounts(arg(args, 0, "filename")?, arg(args, 1, "password")?)?;
                self.render("import_accounts", &result)
            }
            "dump_private_keys" => {
                let keys = self.wallet.dump_private_keys()?;
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                for (key, wif) in keys {
                    object.set(key.to_base58(), Variant::string(wif));
                }
                self.render_variant("dump_private_keys", &object.as_variant())
            }
            "get_private_key" => {
                let key = parse_public_key(arg(args, 0, "pubkey")?)?;
                let secret = self.wallet.get_private_key(&key)?;
                let wif = wallet_api::keys::private_key_to_wif(&secret);
                self.render("get_private_key", &wif)
            }
            "suggest_brain_key" => {
                let info = self.wallet.suggest_brain_key()?;
                self.render("suggest_brain_key", &info)
            }
            "normalize_brain_key" => {
                let text = self.wallet.normalize_brain_key(arg(args, 0, "text")?);
                self.render("normalize_brain_key", &text)
            }
            "derive_owner_keys_from_brain_key" => {
                let brain = arg(args, 0, "brain_key")?;
                let count = match args.get(1) {
                    Some(text) => parse_u32(text)?,
                    None => 1,
                };
                let keys = self
                    .wallet
                    .derive_owner_keys_from_brain_key(brain, count)?;
                self.render("derive_owner_keys_from_brain_key", &keys)
            }
            "get_public_key" => {
                let key = self.wallet.get_public_key(arg(args, 0, "label")?);
                self.render("get_public_key", &key.to_base58())
            }
            "set_key_label" => {
                let key = parse_public_key(arg(args, 0, "key")?)?;
                let result = self.wallet.set_key_label(&key, arg(args, 1, "label")?);
                self.render("set_key_label", &result)
            }
            "get_key_label" => {
                let key = parse_public_key(arg(args, 0, "key")?)?;
                let label = self.wallet.get_key_label(&key);
                self.render("get_key_label", &label)
            }
            "get_blind_accounts" => {
                let accounts = self.wallet.get_blind_accounts();
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                for (label, key) in accounts {
                    object.set(label, Variant::string(key.to_base58()));
                }
                self.render_variant("get_blind_accounts", &object.as_variant())
            }
            "get_my_blind_accounts" => {
                let accounts = self.wallet.get_my_blind_accounts()?;
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                for (label, key) in accounts {
                    object.set(label, Variant::string(key.to_base58()));
                }
                self.render_variant("get_my_blind_accounts", &object.as_variant())
            }
            "get_wallet_filename" => {
                let name = self.wallet.get_wallet_filename();
                self.render("get_wallet_filename", &name)
            }
            "set_wallet_filename" => {
                self.wallet.set_wallet_filename(arg(args, 0, "filename")?);
                Ok(String::new())
            }
            "save_wallet_file" => {
                let filename = args.first().cloned().unwrap_or_default();
                self.wallet.save_wallet_file(&filename)?;
                Ok(String::new())
            }
            "load_wallet_file" => {
                let filename = args.first().cloned().unwrap_or_default();
                let loaded = self.wallet.load_wallet_file(&filename)?;
                self.render("load_wallet_file", &loaded)
            }
            "copy_wallet_file" => {
                let copied = self.wallet.copy_wallet_file(arg(args, 0, "destination")?)?;
                self.render("copy_wallet_file", &copied)
            }
            "encrypt_keys" => {
                self.wallet.encrypt_keys()?;
                Ok(String::new())
            }
            "info" => {
                let info = self.wallet.info()?;
                self.render_variant("info", &info)
            }
            "about" => {
                let about = self.wallet.about();
                self.render_variant("about", &about.as_variant())
            }
            "get_account_count" => {
                let count = self.wallet.get_account_count()?;
                self.render("get_account_count", &count)
            }
            "get_asset_count" => {
                let count = self.wallet.get_asset_count()?;
                self.render("get_asset_count", &count)
            }
            "list_my_accounts" => {
                let accounts = self.wallet.list_my_accounts();
                self.render("list_my_accounts", &accounts)
            }
            "list_accounts" => {
                let accounts = self.wallet.list_accounts(
                    arg(args, 0, "lowerbound")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                for (name, id) in accounts {
                    object.set(name, Variant::string(id));
                }
                self.render_variant("list_accounts", &object.as_variant())
            }
            "list_account_balances" => {
                let balances = self
                    .wallet
                    .list_account_balances(arg(args, 0, "account")?)?;
                self.render("list_account_balances", &balances)
            }
            "list_assets" => {
                let assets = self.wallet.list_assets(
                    arg(args, 0, "lowerbound")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                self.render("list_assets", &assets)
            }
            "get_account" => {
                let account = self.wallet.get_account(arg(args, 0, "account")?)?;
                self.render("get_account", &account)
            }
            "get_account_id" => {
                let id = self.wallet.get_account_id(arg(args, 0, "account")?)?;
                self.render("get_account_id", &id.to_string())
            }
            "get_asset" => {
                let asset = self.wallet.get_asset(arg(args, 0, "asset")?)?;
                self.render("get_asset", &asset)
            }
            "get_asset_id" => {
                let id = self.wallet.get_asset_id(arg(args, 0, "asset")?)?;
                self.render("get_asset_id", &id.to_string())
            }
            "get_bitasset_data" => {
                let data = self.wallet.get_bitasset_data(arg(args, 0, "asset")?)?;
                self.render_variant("get_bitasset_data", &data)
            }
            "get_full_account" => {
                let account = self.wallet.get_full_account(arg(args, 0, "account")?)?;
                self.render("get_full_account", &account)
            }
            "get_object" => {
                let object = self.wallet.get_object(arg(args, 0, "id")?)?;
                self.render_variant("get_object", &object)
            }
            "get_block" => {
                let block = self.wallet.get_block(parse_u32(arg(args, 0, "num")?)?)?;
                self.render("get_block", &block)
            }
            "get_global_properties" => {
                let properties = self.wallet.get_global_properties()?;
                self.render_variant("get_global_properties", &properties)
            }
            "get_dynamic_global_properties" => {
                let properties = self.wallet.get_dynamic_global_properties()?;
                self.render_variant("get_dynamic_global_properties", &properties)
            }
            "get_chain_properties" => {
                let properties = self.wallet.get_chain_properties()?;
                self.render_variant("get_chain_properties", &properties)
            }
            "is_public_key_registered" => {
                let registered = self
                    .wallet
                    .is_public_key_registered(arg(args, 0, "public_key")?)?;
                self.render("is_public_key_registered", &registered)
            }
            "get_key_references" => {
                let keys = args
                    .iter()
                    .map(|text| parse_public_key(text))
                    .collect::<WalletResult<Vec<_>>>()?;
                let references = self.wallet.get_key_references(&keys)?;
                self.render("get_key_references", &references)
            }
            "get_limit_orders" => {
                let orders = self.wallet.get_limit_orders(
                    arg(args, 0, "a")?,
                    arg(args, 1, "b")?,
                    parse_u32(arg(args, 2, "limit")?)?,
                )?;
                self.render("get_limit_orders", &orders)
            }
            "get_call_orders" => {
                let orders = self.wallet.get_call_orders(
                    arg(args, 0, "asset")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                self.render("get_call_orders", &orders)
            }
            "get_settle_orders" => {
                let orders = self.wallet.get_settle_orders(
                    arg(args, 0, "asset")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                self.render("get_settle_orders", &orders)
            }
            "get_collateral_bids" => {
                let bids = self.wallet.get_collateral_bids(
                    arg(args, 0, "asset")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                    parse_u32(arg(args, 2, "start")?)?,
                )?;
                self.render("get_collateral_bids", &bids)
            }
            "get_account_limit_orders" => {
                let ostart_id = args.get(4).cloned();
                let ostart_price = match args.get(5) {
                    Some(text) => Some(parse_json(text)?),
                    None => None,
                };
                let orders = self.wallet.get_account_limit_orders(
                    arg(args, 0, "name")?,
                    arg(args, 1, "base")?,
                    arg(args, 2, "quote")?,
                    parse_u32(arg(args, 3, "limit")?)?,
                    ostart_id,
                    ostart_price,
                )?;
                self.render("get_account_limit_orders", &orders)
            }
            "get_order_book" => {
                let book = self.wallet.get_order_book(
                    arg(args, 0, "base")?,
                    arg(args, 1, "quote")?,
                    parse_u32(arg(args, 2, "limit")?)?,
                )?;
                self.render("get_order_book", &book)
            }
            "get_market_history" => {
                let buckets = self.wallet.get_market_history(
                    arg(args, 0, "symbol1")?,
                    arg(args, 1, "symbol2")?,
                    parse_u32(arg(args, 2, "bucket")?)?,
                    parse_iso_time(arg(args, 3, "start")?)?,
                    parse_iso_time(arg(args, 4, "end")?)?,
                )?;
                self.render("get_market_history", &buckets)
            }
            "get_account_history" => {
                let details = self.wallet.get_account_history(
                    arg(args, 0, "account")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                self.render("get_account_history", &details)
            }
            "get_relative_account_history" => {
                let details = self.wallet.get_relative_account_history(
                    arg(args, 0, "account")?,
                    parse_u32(arg(args, 1, "stop")?)?,
                    parse_u32(arg(args, 2, "limit")?)?,
                    parse_u32(arg(args, 3, "start")?)?,
                )?;
                self.render("get_relative_account_history", &details)
            }
            "get_prototype_operation" => {
                let op = self
                    .wallet
                    .get_prototype_operation(arg(args, 0, "operation_type")?)?;
                self.render("get_prototype_operation", &op)
            }
            "transfer" => {
                let tx = self.wallet.transfer(
                    arg(args, 0, "from")?,
                    arg(args, 1, "to")?,
                    arg(args, 2, "amount")?,
                    arg(args, 3, "asset_symbol")?,
                    arg(args, 4, "memo")?,
                    parse_bool(arg(args, 5, "broadcast")?)?,
                )?;
                self.render("transfer", &tx)
            }
            "issue_asset" => {
                let tx = self.wallet.issue_asset(
                    arg(args, 0, "to_account")?,
                    arg(args, 1, "amount")?,
                    arg(args, 2, "symbol")?,
                    arg(args, 3, "memo")?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render("issue_asset", &tx)
            }
            "sell_asset" => {
                let tx = self.wallet.sell_asset(
                    arg(args, 0, "seller")?,
                    arg(args, 1, "amount_to_sell")?,
                    arg(args, 2, "symbol_to_sell")?,
                    arg(args, 3, "min_to_receive")?,
                    arg(args, 4, "symbol_to_receive")?,
                    parse_u32(arg(args, 5, "timeout_sec")?)?,
                    parse_bool(arg(args, 6, "fill_or_kill")?)?,
                    parse_bool(arg(args, 7, "broadcast")?)?,
                )?;
                self.render("sell_asset", &tx)
            }
            "cancel_order" => {
                let tx = self.wallet.cancel_order(
                    arg(args, 0, "order_id")?,
                    parse_bool(arg(args, 1, "broadcast")?)?,
                )?;
                self.render("cancel_order", &tx)
            }
            "approve_proposal" => {
                let delta = ApprovalDelta::from_variant(&parse_json(arg(args, 2, "delta")?)?, MAX_DEPTH)
                    .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.approve_proposal(
                    arg(args, 0, "fee_paying_account")?,
                    arg(args, 1, "proposal_id")?,
                    &delta,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("approve_proposal", &tx)
            }
            "upgrade_account" => {
                let tx = self.wallet.upgrade_account(
                    arg(args, 0, "name")?,
                    parse_bool(arg(args, 1, "broadcast")?)?,
                )?;
                self.render("upgrade_account", &tx)
            }
            "register_account" => {
                let tx = self.wallet.register_account(
                    arg(args, 0, "name")?,
                    parse_public_key(arg(args, 1, "owner")?)?,
                    parse_public_key(arg(args, 2, "active")?)?,
                    arg(args, 3, "registrar")?,
                    arg(args, 4, "referrer")?,
                    parse_u32(arg(args, 5, "referrer_percent")?)?,
                    parse_bool(arg(args, 6, "broadcast")?)?,
                )?;
                self.render("register_account", &tx)
            }
            "create_account_with_brain_key" => {
                let save_wallet = match args.get(5) {
                    Some(text) => parse_bool(text)?,
                    None => true,
                };
                let tx = self.wallet.create_account_with_brain_key(
                    arg(args, 0, "brain_key")?,
                    arg(args, 1, "account_name")?,
                    arg(args, 2, "registrar")?,
                    arg(args, 3, "referrer")?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                    save_wallet,
                )?;
                self.render("create_account_with_brain_key", &tx)
            }
            "whitelist_account" => {
                let listing = wallet_api::api::AccountListing::from_value(parse_u32(
                    arg(args, 2, "new_listing_status")?,
                )? as u8)?;
                let tx = self.wallet.whitelist_account(
                    arg(args, 0, "authorizing_account")?,
                    arg(args, 1, "account_to_list")?,
                    listing,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("whitelist_account", &tx)
            }
            "create_witness" => {
                let tx = self.wallet.create_witness(
                    arg(args, 0, "owner_account")?,
                    arg(args, 1, "url")?,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("create_witness", &tx)
            }
            "create_committee_member" => {
                let tx = self.wallet.create_committee_member(
                    arg(args, 0, "owner_account")?,
                    arg(args, 1, "url")?,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("create_committee_member", &tx)
            }
            "htlc_create" => {
                let tx = self.wallet.htlc_create(
                    arg(args, 0, "source")?,
                    arg(args, 1, "destination")?,
                    arg(args, 2, "amount")?,
                    arg(args, 3, "asset_symbol")?,
                    arg(args, 4, "hash_algorithm")?,
                    arg(args, 5, "preimage_hash")?,
                    parse_u32(arg(args, 6, "preimage_size")?)?,
                    parse_u32(arg(args, 7, "claim_period_seconds")?)?,
                    arg(args, 8, "memo")?,
                    parse_bool(arg(args, 9, "broadcast")?)?,
                )?;
                self.render("htlc_create", &tx)
            }
            "htlc_redeem" => {
                let tx = self.wallet.htlc_redeem(
                    arg(args, 0, "htlc_id")?,
                    arg(args, 1, "issuer")?,
                    arg(args, 2, "preimage")?.as_bytes(),
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("htlc_redeem", &tx)
            }
            "htlc_extend" => {
                let tx = self.wallet.htlc_extend(
                    arg(args, 0, "htlc_id")?,
                    arg(args, 1, "issuer")?,
                    parse_u32(arg(args, 2, "seconds_to_add")?)?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("htlc_extend", &tx)
            }
            "reserve_asset" => {
                let tx = self.wallet.reserve_asset(
                    arg(args, 0, "from")?,
                    arg(args, 1, "amount")?,
                    arg(args, 2, "symbol")?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("reserve_asset", &tx)
            }
            "settle_asset" => {
                let tx = self.wallet.settle_asset(
                    arg(args, 0, "account")?,
                    arg(args, 1, "amount")?,
                    arg(args, 2, "symbol")?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("settle_asset", &tx)
            }
            "fund_asset_fee_pool" => {
                let tx = self.wallet.fund_asset_fee_pool(
                    arg(args, 0, "from")?,
                    arg(args, 1, "symbol")?,
                    arg(args, 2, "amount")?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("fund_asset_fee_pool", &tx)
            }
            "sign_transaction" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let signed = self
                    .wallet
                    .sign_transaction(tx, parse_bool(arg(args, 1, "broadcast")?)?)?;
                self.render("sign_transaction", &signed)
            }
            "sign_transaction2" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let keys = parse_public_key_array(arg(args, 1, "signing_keys")?)?;
                let signed = self.wallet.sign_transaction2(
                    tx,
                    &keys,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("sign_transaction2", &signed)
            }
            "broadcast_transaction" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let (id, tx) = self.wallet.broadcast_transaction(tx)?;
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                object.set("transaction_id", Variant::string(id));
                object.set("transaction", tx.to_variant(MAX_DEPTH)?);
                self.render_variant("broadcast_transaction", &object.as_variant())
            }
            "add_transaction_signature" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let signed = self.wallet.add_transaction_signature(
                    tx,
                    parse_bool(arg(args, 1, "broadcast")?)?,
                )?;
                self.render("add_transaction_signature", &signed)
            }
            "serialize_transaction" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let text = self.wallet.serialize_transaction(&tx)?;
                self.render("serialize_transaction", &text)
            }
            "get_transaction_id" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let id = self.wallet.get_transaction_id(&tx)?;
                self.render("get_transaction_id", &id)
            }
            "get_transaction_signers" => {
                let tx = parse_signed_transaction(arg(args, 0, "tx")?)?;
                let signers = self.wallet.get_transaction_signers(&tx)?;
                self.render("get_transaction_signers", &signers)
            }
            "sign_memo" => {
                let memo = self.wallet.sign_memo(
                    arg(args, 0, "from")?,
                    arg(args, 1, "to")?,
                    arg(args, 2, "memo")?,
                )?;
                self.render("sign_memo", &memo)
            }
            "read_memo" => {
                let memo = MemoData::from_variant(&parse_json(arg(args, 0, "memo")?)?, MAX_DEPTH)
                    .map_err(|error| WalletError::Json(error.message()))?;
                let text = self.wallet.read_memo(&memo)?;
                self.render("read_memo", &text)
            }
            "sign_message" => {
                let message = self.wallet.sign_message(
                    arg(args, 0, "signer")?,
                    arg(args, 1, "message")?,
                )?;
                self.render("sign_message", &message)
            }
            "verify_signed_message" => {
                let message = SignedMessage::from_variant(&parse_json(arg(args, 0, "message")?)?, MAX_DEPTH)
                    .map_err(|error| WalletError::Json(error.message()))?;
                let verified = self.wallet.verify_signed_message(&message)?;
                self.render("verify_signed_message", &verified)
            }
            "verify_encapsulated_message" => {
                let verified = self
                    .wallet
                    .verify_encapsulated_message(arg(args, 0, "message")?)?;
                self.render("verify_encapsulated_message", &verified)
            }
            "begin_builder_transaction" => {
                let handle = self.wallet.begin_builder_transaction();
                self.render("begin_builder_transaction", &handle)
            }
            "add_operation_to_builder_transaction" => {
                let op = parse_operation(arg(args, 1, "op")?)?;
                self.wallet.add_operation_to_builder_transaction(
                    parse_u32(arg(args, 0, "handle")?)?,
                    op,
                )?;
                Ok(String::new())
            }
            "replace_operation_in_builder_transaction" => {
                let op = parse_operation(arg(args, 2, "op")?)?;
                self.wallet.replace_operation_in_builder_transaction(
                    parse_u32(arg(args, 0, "handle")?)?,
                    parse_u32(arg(args, 1, "index")?)?,
                    op,
                )?;
                Ok(String::new())
            }
            "set_fees_on_builder_transaction" => {
                let fee_asset = args.get(1).map(|s| s.as_str()).unwrap_or("BTS");
                let fee = self.wallet.set_fees_on_builder_transaction(
                    parse_u32(arg(args, 0, "handle")?)?,
                    fee_asset,
                )?;
                self.render("set_fees_on_builder_transaction", &fee)
            }
            "preview_builder_transaction" => {
                let tx = self
                    .wallet
                    .preview_builder_transaction(parse_u32(arg(args, 0, "handle")?)?)?;
                self.render("preview_builder_transaction", &tx)
            }
            "sign_builder_transaction" => {
                let tx = self.wallet.sign_builder_transaction(
                    parse_u32(arg(args, 0, "handle")?)?,
                    parse_bool(arg(args, 1, "broadcast")?)?,
                )?;
                self.render("sign_builder_transaction", &tx)
            }
            "sign_builder_transaction2" => {
                let keys = parse_public_key_array(arg(args, 1, "signing_keys")?)?;
                let tx = self.wallet.sign_builder_transaction2(
                    parse_u32(arg(args, 0, "handle")?)?,
                    &keys,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("sign_builder_transaction2", &tx)
            }
            "propose_builder_transaction" => {
                let expiration = TimePointSec::new(parse_iso_time(arg(args, 1, "expiration")?)?);
                let tx = self.wallet.propose_builder_transaction(
                    parse_u32(arg(args, 0, "handle")?)?,
                    expiration,
                    parse_u32(arg(args, 2, "review_period_seconds")?)?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("propose_builder_transaction", &tx)
            }
            "propose_builder_transaction2" => {
                let expiration = TimePointSec::new(parse_iso_time(arg(args, 2, "expiration")?)?);
                let tx = self.wallet.propose_builder_transaction2(
                    parse_u32(arg(args, 0, "handle")?)?,
                    arg(args, 1, "account")?,
                    expiration,
                    parse_u32(arg(args, 3, "review_period_seconds")?)?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render("propose_builder_transaction2", &tx)
            }
            "remove_builder_transaction" => {
                self.wallet
                    .remove_builder_transaction(parse_u32(arg(args, 0, "handle")?)?)?;
                Ok(String::new())
            }
            "network_add_nodes" => {
                let nodes: Vec<String> = args.to_vec();
                self.wallet.network_add_nodes(&nodes)?;
                Ok(String::new())
            }
            "network_get_connected_peers" => {
                let peers = self.wallet.network_get_connected_peers()?;
                self.render("network_get_connected_peers", &peers)
            }
            "dbg_make_uia" => {
                self.wallet
                    .dbg_make_uia(arg(args, 0, "creator")?, arg(args, 1, "symbol")?)?;
                Ok(String::new())
            }
            "dbg_make_mia" => {
                self.wallet
                    .dbg_make_mia(arg(args, 0, "creator")?, arg(args, 1, "symbol")?)?;
                Ok(String::new())
            }
            "dbg_push_blocks" => {
                self.wallet.dbg_push_blocks(
                    arg(args, 0, "src_filename")?,
                    parse_u32(arg(args, 1, "count")?)?,
                )?;
                Ok(String::new())
            }
            "dbg_generate_blocks" => {
                self.wallet.dbg_generate_blocks(
                    arg(args, 0, "debug_wif_key")?,
                    parse_u32(arg(args, 1, "count")?)?,
                )?;
                Ok(String::new())
            }
            "dbg_stream_json_objects" => {
                self.wallet
                    .dbg_stream_json_objects(arg(args, 0, "filename")?)?;
                Ok(String::new())
            }
            "dbg_update_object" => {
                self.wallet
                    .dbg_update_object(&parse_json(arg(args, 0, "update")?)?)?;
                Ok(String::new())
            }
            "import_account_keys" => {
                let result = self.wallet.import_account_keys(
                    arg(args, 0, "filename")?,
                    arg(args, 1, "password")?,
                    arg(args, 2, "src_account_name")?,
                    arg(args, 3, "dest_account_name")?,
                )?;
                self.render("import_account_keys", &result)
            }
            "import_balance" => {
                let keys = parse_string_array(arg(args, 1, "wif_keys")?)?;
                let txs = self.wallet.import_balance(
                    arg(args, 0, "account")?,
                    &keys,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("import_balance", &txs)
            }
            "borrow_asset" => {
                let tx = self.wallet.borrow_asset(
                    arg(args, 0, "seller")?,
                    arg(args, 1, "amount_to_borrow")?,
                    arg(args, 2, "asset_symbol")?,
                    arg(args, 3, "amount_of_collateral")?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render("borrow_asset", &tx)
            }
            "borrow_asset_ext" => {
                let extensions = protocol::ops::common::Extension::<
                    protocol::asset::market::CallOrderUpdateOptions,
                >::from_variant(&parse_json(arg(args, 4, "extensions")?)?, MAX_DEPTH)
                .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.borrow_asset_ext(
                    arg(args, 0, "seller")?,
                    arg(args, 1, "amount_to_borrow")?,
                    arg(args, 2, "asset_symbol")?,
                    arg(args, 3, "amount_of_collateral")?,
                    extensions,
                    parse_bool(arg(args, 5, "broadcast")?)?,
                )?;
                self.render("borrow_asset_ext", &tx)
            }
            "transfer2" => {
                let tx = self.wallet.transfer2(
                    arg(args, 0, "from")?,
                    arg(args, 1, "to")?,
                    arg(args, 2, "amount")?,
                    arg(args, 3, "asset_symbol")?,
                    arg(args, 4, "memo")?,
                    true,
                )?;
                let mut object = fc_base::variant_object::MutableVariantObject::new();
                object.set("transaction_id", Variant::string(self.wallet.get_transaction_id(&tx)?));
                object.set("transaction", tx.to_variant(MAX_DEPTH)?);
                self.render_variant("transfer2", &object.as_variant())
            }
            "create_asset" => {
                let common = AssetOptions::from_variant(&parse_json(arg(args, 3, "common")?)?, MAX_DEPTH)
                    .map_err(|error| WalletError::Json(error.message()))?;
                let bitasset_opts: Option<BitassetOptions> =
                    Option::from_variant(&parse_json(arg(args, 4, "bitasset_opts")?)?, MAX_DEPTH)
                        .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.create_asset(
                    arg(args, 0, "issuer")?,
                    arg(args, 1, "symbol")?,
                    parse_u32(arg(args, 2, "precision")?)? as u8,
                    common,
                    bitasset_opts,
                    parse_bool(arg(args, 5, "broadcast")?)?,
                )?;
                self.render("create_asset", &tx)
            }
            "update_asset" => {
                let issuer_arg = arg(args, 1, "new_issuer")?;
                let new_issuer = if issuer_arg.is_empty() || issuer_arg == "null" {
                    None
                } else {
                    Some(issuer_arg)
                };
                let new_options =
                    AssetOptions::from_variant(&parse_json(arg(args, 2, "new_options")?)?, MAX_DEPTH)
                        .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.update_asset(
                    arg(args, 0, "symbol_or_id")?,
                    new_issuer,
                    new_options,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("update_asset", &tx)
            }
            "update_asset_issuer" => {
                let tx = self.wallet.update_asset_issuer(
                    arg(args, 0, "symbol_or_id")?,
                    arg(args, 1, "new_issuer")?,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("update_asset_issuer", &tx)
            }
            "update_bitasset" => {
                let new_options =
                    BitassetOptions::from_variant(&parse_json(arg(args, 1, "new_options")?)?, MAX_DEPTH)
                        .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.update_bitasset(
                    arg(args, 0, "symbol_or_id")?,
                    new_options,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("update_bitasset", &tx)
            }
            "get_htlc" => {
                let htlc = self.wallet.get_htlc(arg(args, 0, "htlc_id")?)?;
                self.render("get_htlc", &htlc)
            }
            "update_asset_feed_producers" => {
                let producers = parse_string_array(arg(args, 1, "new_feed_producers")?)?;
                let tx = self.wallet.update_asset_feed_producers(
                    arg(args, 0, "symbol_or_id")?,
                    &producers,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("update_asset_feed_producers", &tx)
            }
            "publish_asset_feed" => {
                let feed = PriceFeed::from_variant(&parse_json(arg(args, 2, "feed")?)?, MAX_DEPTH)
                    .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.publish_asset_feed(
                    arg(args, 0, "publishing_account")?,
                    arg(args, 1, "symbol_or_id")?,
                    feed,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("publish_asset_feed", &tx)
            }
            "get_asset_name" => {
                let name = self.wallet.get_asset_name(arg(args, 0, "symbol_or_id")?)?;
                self.render("get_asset_name", &name)
            }
            "get_asset_symbol" => {
                let symbol = self.wallet.get_asset_symbol(arg(args, 0, "symbol_or_id")?)?;
                self.render("get_asset_symbol", &symbol)
            }
            "claim_asset_fee_pool" => {
                let tx = self.wallet.claim_asset_fee_pool(
                    arg(args, 0, "symbol_or_id")?,
                    arg(args, 1, "amount")?,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("claim_asset_fee_pool", &tx)
            }
            "global_settle_asset" => {
                let price = AssetPrice::from_variant(&parse_json(arg(args, 1, "settle_price")?)?, MAX_DEPTH)
                    .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.global_settle_asset(
                    arg(args, 0, "symbol_or_id")?,
                    price,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("global_settle_asset", &tx)
            }
            "bid_collateral" => {
                let tx = self.wallet.bid_collateral(
                    arg(args, 0, "bidder")?,
                    arg(args, 1, "debt_amount")?,
                    arg(args, 2, "debt_symbol_or_id")?,
                    arg(args, 3, "additional_collateral")?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render("bid_collateral", &tx)
            }
            "get_witness" => {
                let witness = self.wallet.get_witness(arg(args, 0, "owner_account")?)?;
                self.render("get_witness", &witness)
            }
            "get_committee_member" => {
                let member = self.wallet.get_committee_member(arg(args, 0, "owner_account")?)?;
                self.render("get_committee_member", &member)
            }
            "list_witnesses" => {
                let witnesses = self.wallet.list_witnesses(
                    arg(args, 0, "lowerbound")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                self.render("list_witnesses", &witnesses)
            }
            "list_committee_members" => {
                let members = self.wallet.list_committee_members(
                    arg(args, 0, "lowerbound")?,
                    parse_u32(arg(args, 1, "limit")?)?,
                )?;
                self.render("list_committee_members", &members)
            }
            "update_witness" => {
                let tx = self.wallet.update_witness(
                    arg(args, 0, "witness_name")?,
                    arg(args, 1, "url")?,
                    arg(args, 2, "block_signing_key")?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("update_witness", &tx)
            }
            "create_worker" => {
                let begin = TimePointSec::new(parse_iso_time(arg(args, 1, "work_begin_date")?)?);
                let end = TimePointSec::new(parse_iso_time(arg(args, 2, "work_end_date")?)?);
                let daily_pay = fc_base::safe::Safe::new(
                    arg(args, 3, "daily_pay")?
                        .parse::<i64>()
                        .map_err(|_| WalletError::InvalidArgument("daily_pay is not an integer".to_string()))?,
                );
                let settings = parse_json(arg(args, 6, "worker_settings")?)?;
                let tx = self.wallet.create_worker(
                    arg(args, 0, "owner_account")?,
                    begin,
                    end,
                    daily_pay,
                    arg(args, 4, "name")?,
                    arg(args, 5, "url")?,
                    &settings,
                    parse_bool(arg(args, 7, "broadcast")?)?,
                )?;
                self.render("create_worker", &tx)
            }
            "update_worker_votes" => {
                let variant = parse_json(arg(args, 1, "delta")?)?;
                let obj = variant.get_object()?;
                let list = |name: &str| -> WalletResult<Vec<String>> {
                    match obj.get(name) {
                        None | Some(Variant::Null) => Ok(Vec::new()),
                        Some(value) => value
                            .get_array()?
                            .iter()
                            .map(|item| Ok(item.as_string()?))
                            .collect(),
                    }
                };
                let delta = WorkerVoteDelta {
                    vote_for: list("vote_for")?,
                    vote_against: list("vote_against")?,
                    vote_abstain: list("vote_abstain")?,
                };
                let tx = self.wallet.update_worker_votes(
                    arg(args, 0, "account")?,
                    &delta,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("update_worker_votes", &tx)
            }
            "get_vesting_balances" => {
                let balances = self.wallet.get_vesting_balances(arg(args, 0, "account")?)?;
                self.render("get_vesting_balances", &balances)
            }
            "withdraw_vesting" => {
                let tx = self.wallet.withdraw_vesting(
                    arg(args, 0, "witness_name")?,
                    arg(args, 1, "amount")?,
                    arg(args, 2, "asset_symbol")?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("withdraw_vesting", &tx)
            }
            "vote_for_witness" => {
                let tx = self.wallet.vote_for_witness(
                    arg(args, 0, "voting_account")?,
                    arg(args, 1, "witness")?,
                    parse_bool(arg(args, 2, "approve")?)?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("vote_for_witness", &tx)
            }
            "vote_for_committee_member" => {
                let tx = self.wallet.vote_for_committee_member(
                    arg(args, 0, "voting_account")?,
                    arg(args, 1, "committee_member")?,
                    parse_bool(arg(args, 2, "approve")?)?,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("vote_for_committee_member", &tx)
            }
            "set_voting_proxy" => {
                let proxy = match args.get(1).map(|s| s.as_str()) {
                    None | Some("") | Some("null") => None,
                    Some(value) => Some(value),
                };
                let tx = self.wallet.set_voting_proxy(
                    arg(args, 0, "account_to_modify")?,
                    proxy,
                    parse_bool(arg(args, 2, "broadcast")?)?,
                )?;
                self.render("set_voting_proxy", &tx)
            }
            "set_desired_witness_and_committee_member_count" => {
                let tx = self.wallet.set_desired_witness_and_committee_member_count(
                    arg(args, 0, "account_to_modify")?,
                    parse_u32(arg(args, 1, "desired_witnesses")?)? as u16,
                    parse_u32(arg(args, 2, "desired_committee_members")?)? as u16,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("set_desired_witness_and_committee_member_count", &tx)
            }
            "get_account_name" => {
                let name = self.wallet.get_account_name(arg(args, 0, "account")?)?;
                self.render("get_account_name", &name)
            }
            "get_account_history_by_operations" => {
                let variant = parse_json(arg(args, 1, "operation_types")?)?;
                let mut operation_types = Vec::new();
                for item in variant.get_array()? {
                    operation_types.push(item.as_uint64()? as u16);
                }
                let detail = self.wallet.get_account_history_by_operations(
                    arg(args, 0, "account")?,
                    &operation_types,
                    parse_u32(arg(args, 2, "start")?)?,
                    parse_u32(arg(args, 3, "limit")?)?,
                )?;
                self.render("get_account_history_by_operations", &detail)
            }
            "propose_parameter_change" => {
                let expiration = TimePointSec::new(parse_iso_time(arg(args, 1, "expiration")?)?);
                let changed = fc_base::variant_object::VariantObject::from_variant(
                    &parse_json(arg(args, 2, "changed_values")?)?,
                    MAX_DEPTH,
                )
                .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.propose_parameter_change(
                    arg(args, 0, "proposing_account")?,
                    expiration,
                    &changed,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("propose_parameter_change", &tx)
            }
            "propose_fee_change" => {
                let expiration = TimePointSec::new(parse_iso_time(arg(args, 1, "expiration")?)?);
                let changed = fc_base::variant_object::VariantObject::from_variant(
                    &parse_json(arg(args, 2, "changed_values")?)?,
                    MAX_DEPTH,
                )
                .map_err(|error| WalletError::Json(error.message()))?;
                let tx = self.wallet.propose_fee_change(
                    arg(args, 0, "proposing_account")?,
                    expiration,
                    &changed,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render("propose_fee_change", &tx)
            }
            "flood_network" => {
                self.wallet
                    .flood_network(arg(args, 0, "prefix")?, parse_u32(arg(args, 1, "number")?)?)?;
                Ok(String::new())
            }
            "verify_message" => {
                let sig_hex = arg(args, 4, "sig")?;
                let signature = parse_signature_hex(sig_hex)?;
                let verified = self.wallet.verify_message(
                    arg(args, 0, "message")?,
                    arg(args, 1, "account")?,
                    arg(args, 2, "block")?
                        .parse::<i32>()
                        .map_err(|_| WalletError::InvalidArgument("block is not an integer".to_string()))?,
                    arg(args, 3, "msg_time")?,
                    &signature,
                )?;
                self.render("verify_message", &verified)
            }
            "get_blind_balances" => {
                let balances = self.wallet.get_blind_balances(arg(args, 0, "key_or_label")?)?;
                self.render("get_blind_balances", &balances)
            }
            "create_blind_account" => {
                let key = self.wallet.create_blind_account(
                    arg(args, 0, "label")?,
                    arg(args, 1, "brain_key")?,
                )?;
                self.render("create_blind_account", &key)
            }
            "transfer_to_blind" => {
                let pairs = parse_to_amounts(arg(args, 2, "to_amounts")?)?;
                let confirmation = self.wallet.transfer_to_blind(
                    arg(args, 0, "from")?,
                    arg(args, 1, "asset_symbol")?,
                    &pairs,
                    parse_bool(arg(args, 3, "broadcast")?)?,
                )?;
                self.render_variant("transfer_to_blind", &confirmation)
            }
            "transfer_from_blind" => {
                let confirmation = self.wallet.transfer_from_blind(
                    arg(args, 0, "from_blind")?,
                    arg(args, 1, "to_account")?,
                    arg(args, 2, "amount")?,
                    arg(args, 3, "asset_symbol")?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render_variant("transfer_from_blind", &confirmation)
            }
            "blind_transfer" => {
                let confirmation = self.wallet.blind_transfer_cpp(
                    arg(args, 0, "from")?,
                    arg(args, 1, "to")?,
                    arg(args, 2, "amount")?,
                    arg(args, 3, "asset_symbol")?,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render_variant("blind_transfer", &confirmation)
            }
            "blind_history" => {
                let history = self.wallet.blind_history(arg(args, 0, "key_or_account")?);
                self.render("blind_history", &history)
            }
            "receive_blind_transfer" => {
                let from = args.get(1).map(|s| s.as_str()).filter(|s| !s.is_empty());
                let memo = args.get(2).map(|s| s.as_str()).filter(|s| !s.is_empty());
                let receipt = self.wallet.receive_blind_transfer(
                    arg(args, 0, "confirmation_receipt")?,
                    from,
                    memo,
                )?;
                self.render_variant("receive_blind_transfer", &receipt)
            }
            "account_store_map" => {
                let variant = parse_json(arg(args, 3, "key_values")?)?;
                let mut key_values: std::collections::BTreeMap<String, Option<String>> =
                    std::collections::BTreeMap::new();
                for entry in variant.get_object()?.iter() {
                    let value = match entry.value() {
                        Variant::Null => None,
                        other => Some(other.as_string()?),
                    };
                    key_values.insert(entry.key().to_string(), value);
                }
                let tx = self.wallet.account_store_map(
                    arg(args, 0, "account")?,
                    arg(args, 1, "catalog")?,
                    parse_bool(arg(args, 2, "is_to_remove")?)?,
                    &key_values,
                    parse_bool(arg(args, 4, "broadcast")?)?,
                )?;
                self.render("account_store_map", &tx)
            }
            "get_account_storage" => {
                let rows = self.wallet.get_account_storage(
                    arg(args, 0, "account")?,
                    arg(args, 1, "catalog")?,
                )?;
                self.render("get_account_storage", &rows)
            }
            other => Err(WalletError::InvalidArgument(format!(
                "Unknown command '{other}'"
            ))),
        }
    }

    /// Format a value like the C++ CLI: the registered result formatter if
    /// there is one, else pretty JSON.
    pub fn render<T: ToVariant>(&self, command: &str, value: &T) -> WalletResult<String> {
        let variant = value.to_variant(MAX_DEPTH)?;
        self.render_variant(command, &variant)
    }

    /// Format an already converted variant.
    pub fn render_variant(&self, command: &str, variant: &Variant) -> WalletResult<String> {
        if self.rpc_mode.get() {
            self.rpc_result.replace(Some(variant.clone()));
            return Ok(String::new());
        }
        if let Some(text) = format_result(command, variant, &self.wallet)? {
            return Ok(text);
        }
        Ok(fc_io::json::to_pretty_string(variant)?)
    }
}

/// Convert JSON-RPC positional parameters into the string arguments the
/// shell parser produces. Strings stay raw; composites become JSON text.
fn rpc_arguments(method: &str, params: &[Variant]) -> WalletResult<Vec<String>> {
    // `get_key_references` takes a vector in the wallet API but variadic keys
    // in the shell dispatcher.
    if method == "get_key_references" && params.len() == 1 {
        if let Variant::Array(keys) = &params[0] {
            return keys.iter().map(rpc_argument_text).collect();
        }
    }
    params.iter().map(rpc_argument_text).collect()
}

fn rpc_argument_text(value: &Variant) -> WalletResult<String> {
    match value {
        Variant::String(text) => Ok(text.clone()),
        other => other
            .to_json_string(OutputFormatting::LegacyGenerator, MAX_DEPTH)
            .map_err(|error| WalletError::Json(error.message())),
    }
}

fn arg<'a>(args: &'a [String], index: usize, name: &str) -> WalletResult<&'a str> {
    args.get(index)
        .map(|text| text.as_str())
        .ok_or_else(|| WalletError::InvalidArgument(format!("missing argument '{name}'")))
}

fn parse_bool(text: &str) -> WalletResult<bool> {
    match text {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(WalletError::InvalidArgument(format!(
            "'{other}' is not a boolean"
        ))),
    }
}

fn parse_u32(text: &str) -> WalletResult<u32> {
    text.parse()
        .map_err(|_| WalletError::InvalidArgument(format!("'{text}' is not a u32")))
}

fn parse_json(text: &str) -> WalletResult<Variant> {
    Ok(fc_io::json::from_string(text)?)
}

fn parse_public_key(text: &str) -> WalletResult<PublicKeyType> {
    PublicKeyType::from_base58(text).map_err(|error| WalletError::Parse(error.to_string()))
}

fn parse_public_key_array(text: &str) -> WalletResult<Vec<PublicKeyType>> {
    let variant = parse_json(text)?;
    let array = variant
        .get_array()
        .map_err(|_| WalletError::InvalidArgument("expected an array of public keys".to_string()))?;
    array
        .iter()
        .map(|entry| {
            let text = entry.as_string()?;
            parse_public_key(&text)
        })
        .collect()
}

fn parse_string_array(text: &str) -> WalletResult<Vec<String>> {
    let variant = parse_json(text)?;
    variant
        .get_array()?
        .iter()
        .map(|item| Ok(item.as_string()?))
        .collect()
}

fn parse_to_amounts(text: &str) -> WalletResult<Vec<(String, String)>> {
    let variant = parse_json(text)?;
    let mut result = Vec::new();
    match &variant {
        Variant::Array(items) => {
            for item in items {
                let pair = item.get_array()?;
                if pair.len() != 2 {
                    return Err(WalletError::InvalidArgument(
                        "to_amounts entries must be [label, amount]".to_string(),
                    ));
                }
                result.push((pair[0].as_string()?, pair[1].as_string()?));
            }
        }
        Variant::Object(object) => {
            for entry in object.iter() {
                result.push((entry.key().to_string(), entry.value().as_string()?));
            }
        }
        _ => {
            return Err(WalletError::InvalidArgument(
                "to_amounts must be an object or array of pairs".to_string(),
            ))
        }
    }
    Ok(result)
}

fn parse_signature_hex(text: &str) -> WalletResult<[u8; 65]> {
    let mut bytes = [0u8; 65];
    let mut index = 0usize;
    let raw = text.as_bytes();
    let hex_digit = |byte: u8| -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    };
    while index < raw.len() {
        if index / 2 >= 65 {
            return Err(WalletError::Parse("signature is too long".to_string()));
        }
        let high = hex_digit(raw[index])
            .ok_or_else(|| WalletError::Parse("signature is not hexadecimal".to_string()))?;
        let low = raw
            .get(index + 1)
            .copied()
            .and_then(hex_digit)
            .ok_or_else(|| WalletError::Parse("signature is not hexadecimal".to_string()))?;
        bytes[index / 2] = (high << 4) | low;
        index += 2;
    }
    if index / 2 != 65 {
        return Err(WalletError::Parse("signature must be 65 bytes".to_string()));
    }
    Ok(bytes)
}

fn parse_operation(text: &str) -> WalletResult<Operation> {
    Operation::from_variant(&parse_json(text)?, MAX_DEPTH)
        .map_err(|error| WalletError::Json(error.message()))
}

fn parse_signed_transaction(text: &str) -> WalletResult<SignedTransaction> {
    SignedTransaction::from_variant(&parse_json(text)?, MAX_DEPTH)
        .map_err(|error| WalletError::Json(error.message()))
}

/// One event from the shell's input source. `Idle` lets the RPC listeners
/// run while an interactive terminal waits for the next line.
enum InputEvent {
    Line(String),
    Eof,
    Idle,
}

trait InputSource {
    fn next_event(&mut self, wait: Duration) -> WalletResult<InputEvent>;
}

struct BlockingInput<'a, I: BufRead> {
    input: &'a mut I,
}

impl<'a, I: BufRead> InputSource for BlockingInput<'a, I> {
    fn next_event(&mut self, _wait: Duration) -> WalletResult<InputEvent> {
        let mut line = String::new();
        if self.input.read_line(&mut line)? == 0 {
            Ok(InputEvent::Eof)
        } else {
            Ok(InputEvent::Line(line))
        }
    }
}

struct ChannelInput {
    receiver: std::sync::mpsc::Receiver<Option<String>>,
}

impl InputSource for ChannelInput {
    fn next_event(&mut self, wait: Duration) -> WalletResult<InputEvent> {
        match self.receiver.recv_timeout(wait) {
            Ok(Some(line)) => Ok(InputEvent::Line(line)),
            Ok(None) => Ok(InputEvent::Eof),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(InputEvent::Idle),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(InputEvent::Eof),
        }
    }
}

fn parse_log_level(text: &str) -> WalletResult<LogLevel> {
    match text {
        "info" => Ok(LogLevel::Info),
        "debug" => Ok(LogLevel::Debug),
        "warn" => Ok(LogLevel::Warn),
        "error" => Ok(LogLevel::Error),
        "all" => Ok(LogLevel::All),
        _ => Err(WalletError::InvalidArgument(
            "Log level not allowed. Allowed levels are info, debug, warn, error and all."
                .to_string(),
        )),
    }
}

/// `setup_logging` from `programs/cli_wallet/main.cpp`: configure the console
/// logger at the requested level and, when enabled, the rotating RPC file
/// logger under `cli_wallet_logs/<file>`.
fn setup_logging(options: &CliOptions) -> WalletResult<()> {
    let console_level = parse_log_level(&options.logs_rpc_console_level)?;
    let file_level = if options.logs_rpc_file {
        Some(parse_log_level(&options.logs_rpc_file_level)?)
    } else {
        None
    };

    let mut console = ConsoleAppenderConfig::default();
    console.level_colors = vec![
        LevelColor::new(LogLevel::Debug, Color::Green),
        LevelColor::new(LogLevel::Warn, Color::Brown),
        LevelColor::new(LogLevel::Error, Color::Red),
    ];
    let console_variant = console
        .to_variant(20)
        .map_err(|error| WalletError::Json(error.message()))?;
    let mut config = LoggingConfig {
        includes: Vec::new(),
        appenders: vec![AppenderConfig::new("default", "console", console_variant)],
        loggers: Vec::new(),
    };

    let mut default_logger = LoggerConfig::new("default");
    default_logger.level = Optional::from_value(console_level);
    default_logger.add_appender("default");
    config.loggers.push(default_logger);

    if let Some(file_level) = file_level {
        let mut file = FileAppenderConfig::new(
            Path::new("")
                .join("cli_wallet_logs")
                .join(&options.logs_rpc_file_name),
        );
        file.flush = true;
        file.rotate = true;
        file.rotation_interval = fc_base::time::hours(1);
        file.rotation_limit = fc_base::time::days(1);
        let file_variant = file
            .to_variant(5)
            .map_err(|error| WalletError::Json(error.message()))?;
        config
            .appenders
            .push(AppenderConfig::new("rpc", "file", file_variant));
        let mut rpc_logger = LoggerConfig::new("rpc");
        rpc_logger.level = Optional::from_value(file_level);
        rpc_logger.add_appender("rpc");
        config.loggers.push(rpc_logger);
    }

    if !configure_logging(&config) {
        return Err(WalletError::InvalidArgument(
            "failed to configure wallet logging".to_string(),
        ));
    }
    Ok(())
}

/// Run `cli_wallet`: parse `argv`, open the wallet, start the configured
/// wallet RPC listeners, and read commands until `quit`, end of input, or a
/// signal in daemon mode.
///
/// The caller passes any [`RemoteNode`] (`run_binary` connects the real
/// node websocket client).
pub fn run<R: RemoteNode + 'static, I: BufRead, O: Write>(
    argv: &[String],
    remote: R,
    stdin: &mut I,
    stdout: &mut O,
) -> WalletResult<i32> {
    let mut source = BlockingInput { input: stdin };
    run_with_source(argv, remote, &mut source, stdout)
}

fn run_with_source<R: RemoteNode + 'static, O: Write>(
    argv: &[String],
    remote: R,
    input: &mut dyn InputSource,
    stdout: &mut O,
) -> WalletResult<i32> {
    let options = options::parse(argv).map_err(|error| WalletError::Parse(error.to_string()))?;
    if options.help {
        write!(stdout, "{}", options::help_text())?;
        return Ok(0);
    }
    if options.version {
        write!(stdout, "{}", options::version_text())?;
        return Ok(0);
    }
    if options.suggest_brain_key {
        match wallet_api::keys::suggest_brain_key() {
            Ok(info) => {
                write!(stdout, "{}\n", fc_io::json::to_pretty_string(&info.to_variant(MAX_DEPTH)?)?)?;
                return Ok(0);
            }
            Err(error) => {
                writeln!(stdout, "Error: {error}")?;
                return Ok(1);
            }
        }
    }
    setup_logging(&options)?;
    let wallet_path = options.wallet_file.clone();
    let exists = Path::new(&wallet_path).exists();
    let mut wallet_data = if exists {
        load_wallet_data(&wallet_path)?
    } else {
        WalletData::default()
    };
    if exists {
        if let Some(chain_id) = &options.chain_id {
            if !wallet_data.chain_id.eq_ignore_ascii_case(chain_id) {
                writeln!(stdout, "Chain ID in wallet file does not match specified chain ID")?;
                return Ok(1);
            }
        }
    } else {
        match &options.chain_id {
            Some(chain_id) => {
                wallet_data.chain_id = chain_id.clone();
                writeln!(
                    stdout,
                    "Starting a new wallet with chain ID {chain_id} (from CLI)"
                )?;
            }
            None => {
                let chain_id = chain_genesis::egenesis::get_egenesis_chain_id(
                    chain_genesis::egenesis::EgenesisKind::Brief,
                );
                wallet_data.chain_id = chain_id.to_hex();
                writeln!(
                    stdout,
                    "Starting a new wallet with chain ID {} (from egenesis)",
                    wallet_data.chain_id
                )?;
            }
        }
    }
    if let Some(endpoint) = &options.server_rpc_endpoint {
        wallet_data.ws_server = endpoint.clone();
    }
    if let Some(user) = &options.server_rpc_user {
        wallet_data.ws_user = user.clone();
    }
    if let Some(password) = &options.server_rpc_password {
        wallet_data.ws_password = password.clone();
    }

    let mut wallet = WalletApi::new(wallet_data, remote)?;
    wallet.set_wallet_filename(&wallet_path);
    wallet.load_wallet_file("")?;

    let cli = Rc::new(RefCell::new(WalletCli::new(wallet)));
    let mut rpc = crate::rpc::WalletRpcService::start(Rc::clone(&cli), &options)?;

    if options.daemon {
        wait_for_signal_loop(&mut rpc)?;
        rpc.close();
        cli.borrow_mut().wallet.save_wallet_file("")?;
        return Ok(0);
    }

    {
        let cli = cli.borrow();
        write!(
            stdout,
            "\nType \"help\" for a list of available commands.\nType \"gethelp <command>\" for info about individual commands.\n\n"
        )?;
        if cli.wallet.is_new() {
            writeln!(
                stdout,
                "Please use the \"set_password\" method to initialize a new wallet before continuing"
            )?;
        }
    }
    let mut prompted = false;
    loop {
        rpc.drive_once();
        if !cli.borrow().wallet.remote.is_connected() {
            if prompted {
                writeln!(stdout)?;
            }
            writeln!(stdout, "Error: connection to node closed")?;
            break;
        }
        if !prompted {
            let cli = cli.borrow();
            write!(stdout, "{}", cli.prompt())?;
            stdout.flush()?;
            prompted = true;
        }
        match input.next_event(Duration::from_millis(10))? {
            InputEvent::Idle => continue,
            InputEvent::Eof => break,
            InputEvent::Line(line) => {
                prompted = false;
                let result = cli.borrow_mut().execute(&line);
                rpc.drive_once();
                match result {
                    Ok(text) => {
                        if !text.is_empty() {
                            writeln!(stdout, "{text}")?;
                        }
                    }
                    Err(WalletError::Canceled) => break,
                    Err(error) => writeln!(stdout, "Error: {error}")?,
                }
            }
        }
    }
    rpc.close();
    cli.borrow_mut().wallet.save_wallet_file("")?;
    Ok(0)
}

fn wait_for_signal_loop<R: RemoteNode + 'static>(
    rpc: &mut crate::rpc::WalletRpcService<R>,
) -> WalletResult<()> {
    use std::sync::mpsc;
    use std::time::Duration;

    const SIGINT: i32 = 2;
    const SIGQUIT: i32 = 3;
    const SIGTERM: i32 = 15;

    let (sender, receiver) = mpsc::channel();
    let mut threads = Vec::new();
    for signal in [SIGINT, SIGTERM, SIGQUIT] {
        let sender = sender.clone();
        let handler = platform_os::signals::set_signal_handler(
            move |number| {
                let _ = sender.send(number);
            },
            signal,
        )?;
        threads.push(std::thread::spawn(move || {
            let mut handler = handler;
            let _ = handler.wait();
        }));
    }
    drop(sender);
    let mut disconnected = false;
    loop {
        if !rpc.cli().borrow().wallet.remote.is_connected() {
            disconnected = true;
            break;
        }
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(_) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => rpc.drive_once(),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(threads);
    if disconnected {
        eprintln!("Connection to node closed");
    }
    Ok(())
}

/// Run `cli_wallet` against a live node at `--server-rpc-endpoint`.
///
/// The C++ `main` reads the wallet file (when it exists) to find `ws_server`,
/// `ws_user` and `ws_password`, applies the command-line overrides, connects
/// with `websocket_client` and logs in through `login_api`, then constructs
/// `wallet_api` and enters the shell. Help/version/brain-key modes do not need
/// a connection.
pub fn run_binary<I: BufRead, O: Write>(
    argv: &[String],
    stdin: &mut I,
    stdout: &mut O,
) -> WalletResult<i32> {
    let options = options::parse(argv).map_err(|error| WalletError::Parse(error.to_string()))?;
    if options.help || options.version || options.suggest_brain_key {
        // These paths return before constructing WalletApi, so the remote is
        // never called; use the in-memory fixture as a placeholder.
        let remote = wallet_api::fixture::FixtureNode::new();
        return run(argv, remote, stdin, stdout);
    }

    let wallet_path = &options.wallet_file;
    let mut data = if Path::new(wallet_path).exists() {
        load_wallet_data(wallet_path)?
    } else {
        WalletData::default()
    };
    if let Some(endpoint) = &options.server_rpc_endpoint {
        data.ws_server = endpoint.clone();
    }
    if let Some(user) = &options.server_rpc_user {
        data.ws_user = user.clone();
    }
    if let Some(password) = &options.server_rpc_password {
        data.ws_password = password.clone();
    }
    let remote = wallet_api::websocket::WebsocketRemote::connect(
        &data.ws_server,
        &data.ws_user,
        &data.ws_password,
    )?;
    if options.daemon {
        let mut empty = std::io::Cursor::new(Vec::<u8>::new());
        return run(argv, remote, &mut empty, stdout);
    }

    // Read the terminal on a helper thread so the main thread can drive the
    // wallet RPC listeners while the prompt is idle. The wallet and remote are
    // not `Send`, so all wallet work stays on the main thread.
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::BufRead as _;
        let stdin = std::io::stdin();
        let mut input = stdin.lock();
        loop {
            let mut line = String::new();
            match input.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if sender.send(Some(line)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = sender.send(None);
    });
    let mut source = ChannelInput { receiver };
    run_with_source(argv, remote, &mut source, stdout)
}

/// Parse the options and return them; used by a binary entry point.
pub fn parse_options(argv: &[String]) -> WalletResult<CliOptions> {
    options::parse(argv).map_err(|error| WalletError::Parse(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wallet_api::fixture::FixtureNode;
    use wallet_api::keys::{derive_private_key, private_key_to_wif, public_key_from_secret};

    #[test]
    fn tokenizer_handles_quotes_and_escapes() {
        assert_eq!(
            tokenize(r#"transfer alice bob "1.5" BTS "hello world" true"#),
            vec!["transfer", "alice", "bob", "1.5", "BTS", "hello world", "true"]
        );
        assert_eq!(tokenize(r#"a\ b 'c d'"#), vec!["a b", "c d"]);
        assert_eq!(tokenize(""), Vec::<String>::new());
        assert_eq!(tokenize("   "), Vec::<String>::new());
    }

    #[test]
    fn commands_split_into_name_and_arguments() {
        assert_eq!(
            parse_command("unlock secret"),
            Some(CliCommand {
                name: "unlock".into(),
                args: vec!["secret".into()]
            })
        );
        assert_eq!(parse_command("   "), None);
    }

    #[test]
    fn help_lists_commands_and_gethelp_finds_them() {
        let (mut cli, _, _) = cli();
        let help = cli.help();
        assert!(help.contains("signed_transaction transfer("));
        assert!(help.contains("void unlock("));
        assert!(cli
            .gethelp("transfer")
            .unwrap()
            .trim_start()
            .starts_with("Transfer"));
        // The C++ prints "No help defined" instead of throwing.
        assert!(cli
            .gethelp("nope")
            .unwrap()
            .contains("No help defined for method nope"));
    }

    fn cli() -> (WalletCli<FixtureNode>, FixtureNode, String) {
        let secret = derive_private_key("ALICE BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let wif = private_key_to_wif(&secret);
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_account("1.2.18", "bob", &[public_key_from_secret(
                &derive_private_key("BOB BRAIN", 0).unwrap(),
            )])
            .with_asset("1.3.0", "BTS", 5, "1.2.17");
        let wallet = WalletApi::new(WalletData::default(), node.clone()).unwrap();
        (WalletCli::new(wallet), node, wif)
    }

    #[test]
    fn password_commands_change_the_prompt() {
        let (mut cli, _, _) = cli();
        assert_eq!(cli.prompt(), PROMPT_NEW);
        cli.execute("set_password pw").unwrap();
        assert_eq!(cli.prompt(), PROMPT_LOCKED);
        cli.execute("unlock pw").unwrap();
        assert_eq!(cli.prompt(), PROMPT_UNLOCKED);
        cli.execute("lock").unwrap();
        assert_eq!(cli.prompt(), PROMPT_LOCKED);
        assert!(cli.execute("unlock wrong").is_err());
    }

    #[test]
    fn import_and_query_commands_dispatch() {
        let (mut cli, _, wif) = cli();
        cli.execute("set_password pw").unwrap();
        cli.execute("unlock pw").unwrap();
        cli.execute(&format!("import_key alice {wif}")).unwrap();
        let accounts = cli.execute("list_my_accounts").unwrap();
        assert!(accounts.contains("alice"));
        let balances = cli.execute("list_account_balances alice").unwrap();
        // The balance formatter handles the command and there are no balances.
        assert_eq!(balances, "");
        let count = cli.execute("get_account_count").unwrap();
        assert_eq!(count, "2");
        let reserved = cli.execute("reserve_asset alice 1 BTS false").unwrap();
        assert!(reserved.contains("signatures"));
    }

    #[test]
    fn transfer_command_signs() {
        let (mut cli, _, wif) = cli();
        cli.execute("set_password pw").unwrap();
        cli.execute("unlock pw").unwrap();
        cli.execute(&format!("import_key alice {wif}")).unwrap();
        let result = cli
            .execute(r#"transfer alice bob 1 BTS "" false"#)
            .unwrap();
        assert!(result.contains("signatures"));
        assert_eq!(cli.wallet.remote.broadcast_transactions().len(), 0);
        cli.execute(r#"transfer alice bob 1 BTS "" true"#)
            .unwrap();
        assert_eq!(cli.wallet.remote.broadcast_transactions().len(), 1);
    }

    #[test]
    fn unknown_commands_and_bad_arguments_are_errors() {
        let (mut cli, _, _) = cli();
        assert!(matches!(
            cli.execute("nope"),
            Err(WalletError::InvalidArgument(_))
        ));
        assert!(matches!(
            cli.execute("transfer alice"),
            Err(WalletError::InvalidArgument(_))
        ));
        assert!(matches!(
            cli.execute("transfer alice bob 1 BTS memo maybe"),
            Err(WalletError::InvalidArgument(_))
        ));
    }

    #[test]
    fn a_scripted_session_runs_and_saves() {
        let directory = std::env::temp_dir().join(format!("wallet-cli-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let wallet_file = directory.join("wallet.json");
        let wallet_file_text = wallet_file.to_string_lossy().to_string();
        let _ = std::fs::remove_file(&wallet_file);

        let secret = derive_private_key("ALICE BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let wif = private_key_to_wif(&secret);
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17");
        let argv: Vec<String> = vec![
            "cli_wallet".into(),
            "--chain-id".into(),
            wallet_api::fixture::FIXTURE_CHAIN_ID.into(),
            "--wallet-file".into(),
            wallet_file_text.clone(),
        ];
        let script = format!(
            "set_password pw\nunlock pw\nimport_key alice {wif}\nlist_my_accounts\nquit\n"
        );
        let mut input = script.as_bytes();
        let mut output: Vec<u8> = Vec::new();
        let code = run(&argv, node, &mut input, &mut output).unwrap();
        assert_eq!(code, 0);
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("Please use the \"set_password\""));
        assert!(text.contains("unlocked >>> "));
        assert!(text.contains("alice"));
        // The wallet file was written with the password.
        let saved = load_wallet_data(&wallet_file).unwrap();
        assert!(!saved.cipher_keys.is_empty());
        assert!(saved.my_accounts.iter().any(|a| a.name().unwrap() == "alice"));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn interactive_idle_loop_serves_rpc_until_input_closes() {
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        let directory = std::env::temp_dir().join(format!(
            "wallet-cli-rpc-idle-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let wallet_file = directory.join("wallet.json");
        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let argv: Vec<String> = vec![
            "cli_wallet".into(),
            "--chain-id".into(),
            wallet_api::fixture::FIXTURE_CHAIN_ID.into(),
            "--wallet-file".into(),
            wallet_file.to_string_lossy().to_string(),
            "--rpc-http-endpoint".into(),
            format!("127.0.0.1:{port}"),
        ];
        let (sender, receiver) = std::sync::mpsc::channel::<Option<String>>();
        let close_sender = sender.clone();
        let client = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let reply = loop {
                match TcpStream::connect(("127.0.0.1", port)) {
                    Ok(mut stream) => {
                        use std::io::{Read, Write};
                        let body = r#"{"id":1,"method":"is_new","params":[]}"#;
                        let request = format!(
                            "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        stream.write_all(request.as_bytes()).unwrap();
                        let mut reply = String::new();
                        stream.read_to_string(&mut reply).unwrap();
                        break reply;
                    }
                    Err(_) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("could not connect to wallet RPC: {error}"),
                }
            };
            let _ = close_sender.send(None);
            reply
        });
        let mut source = ChannelInput { receiver };
        let mut output: Vec<u8> = Vec::new();
        let code = run_with_source(
            &argv,
            FixtureNode::new(),
            &mut source,
            &mut output,
        )
        .unwrap();
        let reply = client.join().unwrap();
        assert_eq!(code, 0);
        assert!(reply.contains(r#""result":true"#), "{reply}");
        assert!(String::from_utf8(output).unwrap().contains("new >>> "));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn logging_levels_are_applied_and_validated() {
        let mut options = options::parse(&["cli_wallet".to_string()]).unwrap();
        options.logs_rpc_console_level = "warn".to_string();
        setup_logging(&options).unwrap();
        assert_eq!(
            fc_base::log::logger::Logger::get("default").get_log_level(),
            LogLevel::Warn
        );
        options.logs_rpc_console_level = "bogus".to_string();
        assert!(setup_logging(&options).is_err());
    }

    #[test]
    fn help_and_version_options_print_and_exit() {
        let node = FixtureNode::new();
        let mut input: &[u8] = b"";
        let mut output: Vec<u8> = Vec::new();
        let argv: Vec<String> = vec!["cli_wallet".into(), "--help".into()];
        assert_eq!(run(&argv, node.clone(), &mut input, &mut output).unwrap(), 0);
        assert!(String::from_utf8(output).unwrap().contains("wallet-file"));

        let mut output: Vec<u8> = Vec::new();
        let argv: Vec<String> = vec!["cli_wallet".into(), "--version".into()];
        assert_eq!(run(&argv, node, &mut input, &mut output).unwrap(), 0);
        assert!(String::from_utf8(output).unwrap().contains("Version:"));
    }
}
