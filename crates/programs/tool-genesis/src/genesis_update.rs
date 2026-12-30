//! `genesis_update.cpp`: patch a genesis state with dev keys.
//!
//! The C++ program:
//!
//! 1. parses the Boost.Program_options command line (title "BitShares empty
//!    blocks", copied as is, like the `empty_blocks:` error prefix);
//! 2. requires `--genesis-json` and `--out`;
//! 3. reads the genesis JSON and converts it with `as<genesis_state_type>(20)`
//!    (the `create_example_genesis()` fallback is unreachable, since the option
//!    is required before the branch);
//! 4. appends `--dev-account-count` accounts and `--dev-balance-count`
//!    balances, all keyed from `dev_key_prefix + prefix + index`;
//! 5. rewrites the first `initial_active_witnesses` witness candidates and
//!    their accounts with dev keys;
//! 6. saves the state as pretty JSON at the default depth of 200.
//!
//! ## Differences from the C++
//!
//! The C++ indexes `initial_witness_candidates[i]` and `initial_accounts[k]`
//! without checking, and `std::map::operator[]` silently inserts index 0 for a
//! missing witness account name. The port reproduces the `operator[]` default
//! and turns the out-of-bounds cases into [`ToolError::Genesis`] instead of
//! undefined behavior. A file that cannot be read is
//! [`ToolError::GenesisFile`] (the C++ reads nothing and then fails in the JSON
//! parser).
//!
//! Public-key derivation goes through [`crate::ecc::Secp256k1`], backed by
//! `platform-crypto`'s native secp256k1 implementation, so runs that derive
//! dev keys or witness keys produce real curve points.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chain_genesis::genesis_state::{GenesisState, InitialAccount, InitialBalance};
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, OutputFormatting};
use fc_io::fstream::read_file_contents;
use fc_io::json;
use util_misc::program_options::{
    parse_command_line, OptionSpec, OptionsDescription,
};

use crate::ecc::PublicKeyDeriver;
use crate::error::ToolError;
use crate::genesis_util::{dev_key_public, public_key_address, RunOutput};

/// The depth of `as<genesis_state_type>(20)`.
pub const GENESIS_JSON_DEPTH: u32 = 20;
/// `DEFAULT_MAX_RECURSION_DEPTH`, for parsing and for saving.
pub const JSON_DEPTH: u32 = 200;
/// `uint64_t(1000) * uint64_t(1000) * uint64_t(100000)`.
pub const DEFAULT_DEV_BALANCE_AMOUNT: u64 = 100_000_000_000;

/// The parsed command line of `genesis_update`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisUpdateOptions {
    pub genesis_json: PathBuf,
    pub out: PathBuf,
    pub dev_account_prefix: String,
    pub dev_key_prefix: String,
    pub dev_account_count: u32,
    pub dev_balance_count: u32,
    pub dev_balance_amount: u64,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenesisUpdateCommand {
    /// `--help`: print the options and exit 1, as the C++ does.
    Help,
    /// Run with these options.
    Run(GenesisUpdateOptions),
}

/// The Boost.Program_options description, in the C++ order and with its
/// (copy-pasted) descriptions.
pub fn options_description() -> OptionsDescription {
    OptionsDescription::new("BitShares empty blocks")
        .add_option(
            OptionSpec::flag("help")
                .short('h')
                .describe("Print this help message and exit."),
        )
        .add_option(
            OptionSpec::value("genesis-json")
                .short('g')
                .describe("File to read genesis state from"),
        )
        .add_option(
            OptionSpec::value("out")
                .short('o')
                .describe("File to output new genesis to"),
        )
        .add_option(
            OptionSpec::value("dev-account-prefix")
                .describe("Prefix for dev accounts")
                .default_value("devacct"),
        )
        .add_option(
            OptionSpec::value("dev-key-prefix")
                .describe("Prefix for dev key")
                .default_value("devkey-"),
        )
        .add_option(
            OptionSpec::value("dev-account-count")
                .describe("Prefix for dev accounts")
                .default_value("0"),
        )
        .add_option(
            OptionSpec::value("dev-balance-count")
                .describe("Prefix for dev balances")
                .default_value("0"),
        )
        .add_option(
            OptionSpec::value("dev-balance-amount")
                .describe("Amount in each dev balance")
                .default_value("100000000000"),
        )
}

/// Parse `args` (`argv`, program name first).
pub fn parse_options(args: &[String]) -> Result<GenesisUpdateCommand, ToolError> {
    let description = options_description();
    let options = parse_command_line(args, &description).map_err(ToolError::Options)?;

    // Boost validates typed values while storing, before the help check, so
    // convert everything first and keep the same order of failures.
    let dev_account_count = options
        .get::<u32>("dev-account-count")
        .map_err(ToolError::Options)?
        .unwrap_or(0);
    let dev_balance_count = options
        .get::<u32>("dev-balance-count")
        .map_err(ToolError::Options)?
        .unwrap_or(0);
    let dev_balance_amount = options
        .get::<u64>("dev-balance-amount")
        .map_err(ToolError::Options)?
        .unwrap_or(0);
    let genesis_json = options
        .get::<PathBuf>("genesis-json")
        .map_err(ToolError::Options)?;
    let out = options.get::<PathBuf>("out").map_err(ToolError::Options)?;

    if options.count("help") > 0 {
        return Ok(GenesisUpdateCommand::Help);
    }
    let genesis_json = genesis_json.ok_or(ToolError::MissingOption("genesis-json"))?;
    let out = out.ok_or(ToolError::MissingOption("out"))?;

    Ok(GenesisUpdateCommand::Run(GenesisUpdateOptions {
        genesis_json,
        out,
        dev_account_prefix: options
            .value("dev-account-prefix")
            .unwrap_or("devacct")
            .to_string(),
        dev_key_prefix: options
            .value("dev-key-prefix")
            .unwrap_or("devkey-")
            .to_string(),
        dev_account_count,
        dev_balance_count,
        dev_balance_amount,
    }))
}

/// Read and convert the genesis JSON file.
pub fn load_genesis(path: &Path) -> Result<GenesisState, ToolError> {
    let text = read_file_contents(path).map_err(|source| ToolError::GenesisFile {
        path: path.display().to_string(),
        source,
    })?;
    parse_genesis(&text)
}

/// `fc::json::from_string(text).as<genesis_state_type>(20)`.
pub fn parse_genesis(text: &str) -> Result<GenesisState, ToolError> {
    let variant = json::from_string(text).map_err(ToolError::GenesisJson)?;
    GenesisState::from_variant(&variant, GENESIS_JSON_DEPTH).map_err(ToolError::Variant)
}

/// The pretty JSON that `fc::json::save_to_file` writes.
pub fn render_genesis(genesis: &GenesisState) -> Result<String, ToolError> {
    json::to_pretty_string_of(
        genesis,
        OutputFormatting::StringifyLargeIntsAndDoubles,
        JSON_DEPTH,
    )
    .map_err(ToolError::Json)
}

/// `fc::json::save_to_file(genesis, output_filename)`.
pub fn save_genesis(genesis: &GenesisState, path: &Path) -> Result<(), ToolError> {
    json::save_value_to_file(
        genesis,
        path,
        true,
        OutputFormatting::StringifyLargeIntsAndDoubles,
        JSON_DEPTH,
    )
    .map_err(|error| ToolError::GenesisOutput {
        path: path.display().to_string(),
        error,
    })
}

/// Steps 4 and 5 of the C++ program on an already parsed state.
pub fn update_genesis<D: PublicKeyDeriver + ?Sized>(
    genesis: &mut GenesisState,
    options: &GenesisUpdateOptions,
    deriver: &D,
) -> Result<(), ToolError> {
    let dev_key_prefix = options.dev_key_prefix.as_str();

    for index in 0..options.dev_account_count {
        let name = format!("{}{index}", options.dev_account_prefix);
        let owner_key = dev_key_public(deriver, dev_key_prefix, "owner-", index)?;
        let active_key = dev_key_public(deriver, dev_key_prefix, "active-", index)?;
        genesis
            .initial_accounts
            .push(InitialAccount::new(name, owner_key, active_key, false));
    }

    for index in 0..options.dev_balance_count {
        let public_key = dev_key_public(deriver, dev_key_prefix, "balance-", index)?;
        let amount = Safe::<i64>::try_from_int(options.dev_balance_amount).map_err(|error| {
            ToolError::Genesis(format!(
                "dev balance amount {} does not fit a share: {}",
                options.dev_balance_amount,
                error.message()
            ))
        })?;
        genesis.initial_balances.push(InitialBalance {
            owner: public_key_address(&public_key),
            asset_symbol: "CORE".to_string(),
            amount,
        });
    }

    let mut name2index: BTreeMap<String, usize> = BTreeMap::new();
    for (index, account) in genesis.initial_accounts.iter().enumerate() {
        // `name2index[name] = i` in the C++: a repeated name keeps the last.
        name2index.insert(account.name.clone(), index);
    }

    let active_witnesses = genesis.initial_active_witnesses;
    let mut i: u64 = 0;
    while i < active_witnesses {
        let position = usize::try_from(i)
            .map_err(|_| ToolError::Genesis(format!("witness index {i} does not fit a usize")))?;
        if position >= genesis.initial_witness_candidates.len() {
            return Err(ToolError::Genesis(format!(
                "initial_active_witnesses is {active_witnesses} but there are only {} witness candidates",
                genesis.initial_witness_candidates.len()
            )));
        }
        let owner_name = genesis.initial_witness_candidates[position]
            .owner_name
            .clone();
        // The C++ uses name2index[owner_name] on a std::map: a missing name
        // inserts index 0.
        let account_index = match name2index.get(&owner_name) {
            Some(index) => *index,
            None => {
                name2index.insert(owner_name.clone(), 0);
                0
            }
        };
        if account_index >= genesis.initial_accounts.len() {
            return Err(ToolError::Genesis(format!(
                "witness '{owner_name}' maps to initial account {account_index} but there are only {} initial accounts",
                genesis.initial_accounts.len()
            )));
        }
        if !owner_name.starts_with("init") {
            return Err(ToolError::ActiveWitnesses {
                count: active_witnesses,
            });
        }
        let index = u32::try_from(i).map_err(|_| {
            ToolError::Genesis(format!(
                "initial_active_witnesses {active_witnesses} exceeds the 32-bit dev-key index"
            ))
        })?;
        let block_signing_key =
            dev_key_public(deriver, dev_key_prefix, "wit-block-signing-", index)?;
        let owner_key = dev_key_public(deriver, dev_key_prefix, "wit-owner-", index)?;
        let active_key = dev_key_public(deriver, dev_key_prefix, "wit-active-", index)?;

        genesis.initial_witness_candidates[position].block_signing_key = block_signing_key;
        genesis.initial_accounts[account_index].owner_key = owner_key;
        genesis.initial_accounts[account_index].active_key = active_key;
        i += 1;
    }
    Ok(())
}

/// `main`: `args` is `argv`, so `args[0]` is the program name.
pub fn run<D: PublicKeyDeriver + ?Sized>(args: &[String], deriver: &D) -> RunOutput {
    let mut output = RunOutput::new();

    let options = match parse_options(args) {
        Ok(GenesisUpdateCommand::Help) => {
            output.print_stdout(options_description().help_text());
            // The C++ prints the description and then an extra "\n".
            output.print_stdout("\n");
            output.exit_code = 1;
            return output;
        }
        Ok(GenesisUpdateCommand::Run(options)) => options,
        Err(ToolError::Options(error)) => {
            output.print_stderr(format!(
                "empty_blocks:  error parsing command line: {error}\n"
            ));
            output.exit_code = 1;
            return output;
        }
        Err(error) => {
            output.print_stderr(format!("{error}\n"));
            output.exit_code = 1;
            return output;
        }
    };

    output.print_stderr(format!(
        "update_genesis:  Reading genesis from file {}\n",
        options.genesis_json.display()
    ));

    let result = load_genesis(&options.genesis_json).and_then(|mut genesis| {
        update_genesis(&mut genesis, &options, deriver)?;
        save_genesis(&genesis, &options.out)
    });
    match result {
        Ok(()) => output,
        Err(error) => {
            output.exit_code = 1;
            if matches!(error, ToolError::ActiveWitnesses { .. }) {
                output.print_stderr(format!("{error}\n"));
            } else {
                output.print_stdout(format!("{error}\n"));
            }
            output
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecc::test_keys::DeterministicTestDeriver;
    use crate::ecc::Secp256k1;
    use protocol::types::public_key::PublicKeyType;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    fn sample_options() -> GenesisUpdateOptions {
        GenesisUpdateOptions {
            genesis_json: PathBuf::from("genesis.json"),
            out: PathBuf::from("out.json"),
            dev_account_prefix: "devacct".to_string(),
            dev_key_prefix: "devkey-".to_string(),
            dev_account_count: 0,
            dev_balance_count: 0,
            dev_balance_amount: DEFAULT_DEV_BALANCE_AMOUNT,
        }
    }

    fn temp_path(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "tool-genesis-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    /// A small but complete genesis document. The keys and the address are the
    /// fixed vectors from protocol's public-key tests.
    const SAMPLE_JSON: &str = r#"{
  "initial_timestamp": "2015-06-08T14:00:00",
  "max_core_supply": 1000000000000000,
  "initial_active_witnesses": 1,
  "initial_accounts": [
    {
      "name": "init0",
      "owner_key": "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ",
      "active_key": "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ",
      "is_lifetime_member": true
    },
    {
      "name": "nathan",
      "owner_key": "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ"
    }
  ],
  "initial_balances": [
    {
      "owner": "BTS2TV2inGW5NqSQ5mUaSAu9GCV5mZ7azn3w",
      "asset_symbol": "CORE",
      "amount": 1000
    }
  ],
  "initial_witness_candidates": [
    {
      "owner_name": "init0",
      "block_signing_key": "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ"
    }
  ]
}"#;

    #[test]
    fn parses_the_defaults() {
        let args = argv(&["genesis_update", "--genesis-json", "in.json", "-o", "out.json"]);
        match parse_options(&args).unwrap() {
            GenesisUpdateCommand::Run(options) => {
                assert_eq!(options.genesis_json, PathBuf::from("in.json"));
                assert_eq!(options.out, PathBuf::from("out.json"));
                assert_eq!(options.dev_account_prefix, "devacct");
                assert_eq!(options.dev_key_prefix, "devkey-");
                assert_eq!(options.dev_account_count, 0);
                assert_eq!(options.dev_balance_count, 0);
                assert_eq!(options.dev_balance_amount, 100_000_000_000);
            }
            GenesisUpdateCommand::Help => panic!("expected a run"),
        }
    }

    #[test]
    fn parses_explicit_values() {
        let args = argv(&[
            "genesis_update",
            "-g",
            "g.json",
            "-o",
            "o.json",
            "--dev-account-prefix",
            "acct",
            "--dev-key-prefix",
            "k-",
            "--dev-account-count",
            "2",
            "--dev-balance-count=3",
            "--dev-balance-amount",
            "7",
        ]);
        assert_eq!(
            parse_options(&args).unwrap(),
            GenesisUpdateCommand::Run(GenesisUpdateOptions {
                genesis_json: PathBuf::from("g.json"),
                out: PathBuf::from("o.json"),
                dev_account_prefix: "acct".to_string(),
                dev_key_prefix: "k-".to_string(),
                dev_account_count: 2,
                dev_balance_count: 3,
                dev_balance_amount: 7,
            })
        );
    }

    #[test]
    fn help_is_reported_after_value_validation() {
        assert_eq!(
            parse_options(&argv(&["genesis_update", "--help"])).unwrap(),
            GenesisUpdateCommand::Help
        );
        // Boost validates values while storing, before main looks at --help.
        assert!(matches!(
            parse_options(&argv(&[
                "genesis_update",
                "--help",
                "--dev-account-count",
                "x"
            ])),
            Err(ToolError::Options(_))
        ));
    }

    #[test]
    fn required_options_are_checked_in_the_cpp_order() {
        assert_eq!(
            parse_options(&argv(&["genesis_update"])).unwrap_err().to_string(),
            "--genesis-json option is required"
        );
        assert_eq!(
            parse_options(&argv(&["genesis_update", "--genesis-json", "x"]))
                .unwrap_err()
                .to_string(),
            "--out option is required"
        );
    }

    #[test]
    fn unknown_options_are_parse_errors() {
        assert!(matches!(
            parse_options(&argv(&["genesis_update", "--nope"])),
            Err(ToolError::Options(_))
        ));
    }

    #[test]
    fn parses_a_sample_genesis() {
        let genesis = parse_genesis(SAMPLE_JSON).unwrap();
        assert_eq!(genesis.initial_timestamp.sec_since_epoch(), 1_433_772_000);
        assert_eq!(genesis.max_core_supply, Safe::new(1_000_000_000_000_000));
        assert_eq!(genesis.initial_active_witnesses, 1);
        assert_eq!(genesis.initial_accounts.len(), 2);
        assert_eq!(genesis.initial_accounts[0].name, "init0");
        assert!(genesis.initial_accounts[0].is_lifetime_member);
        // The C++ reflected from_variant assigns fields after default
        // construction, so the constructor's active-from-owner fallback does
        // not run for a member that is missing from the JSON.
        assert_eq!(genesis.initial_accounts[1].name, "nathan");
        assert_eq!(
            genesis.initial_accounts[1].active_key,
            PublicKeyType::default()
        );
        assert_eq!(genesis.initial_balances.len(), 1);
        assert_eq!(genesis.initial_balances[0].asset_symbol, "CORE");
        assert_eq!(genesis.initial_balances[0].amount, Safe::new(1000));
        assert_eq!(genesis.initial_witness_candidates.len(), 1);
        assert_eq!(genesis.initial_witness_candidates[0].owner_name, "init0");
    }

    #[test]
    fn an_empty_object_is_the_default_state() {
        assert_eq!(parse_genesis("{}").unwrap(), GenesisState::default());
    }

    #[test]
    fn malformed_genesis_is_rejected() {
        // A JSON syntax error.
        assert!(matches!(parse_genesis("{"), Err(ToolError::GenesisJson(_))));
        // Valid JSON, wrong shape: the C++ bad_cast.
        assert!(matches!(
            parse_genesis("\"just a string\""),
            Err(ToolError::Variant(_))
        ));
        assert!(matches!(
            parse_genesis(r#"{"initial_accounts": 5}"#),
            Err(ToolError::Variant(_))
        ));
        assert!(matches!(
            parse_genesis(r#"{"max_core_supply": "abc"}"#),
            Err(ToolError::Variant(_))
        ));
        assert!(matches!(
            parse_genesis(r#"{"initial_accounts": [{"owner_key": "nope"}]}"#),
            Err(ToolError::Variant(_))
        ));
        assert!(matches!(
            parse_genesis(r#"{"initial_timestamp": "nope"}"#),
            Err(ToolError::Variant(_))
        ));
    }

    #[test]
    fn update_adds_dev_accounts_balances_and_witness_keys() {
        let mut genesis = parse_genesis(SAMPLE_JSON).unwrap();
        let options = GenesisUpdateOptions {
            dev_account_count: 1,
            dev_balance_count: 1,
            dev_balance_amount: 500,
            ..sample_options()
        };
        update_genesis(&mut genesis, &options, &DeterministicTestDeriver).unwrap();

        // The witness account (init0) got the witness keys.
        assert_eq!(genesis.initial_accounts.len(), 3);
        assert_eq!(genesis.initial_accounts[0].name, "init0");
        // Values precomputed independently for the documented test deriver
        // (0x02 || sha256(seed)).
        assert_eq!(
            genesis.initial_accounts[0].owner_key.to_base58(),
            "BTS5LTY2j2jy4wZCNcpRPboSjg3vvZKWQhBMrMh5iSMwfhYfupUhc"
        );
        assert_eq!(
            genesis.initial_accounts[0].active_key.to_base58(),
            "BTS6521WkZcZhPqtjZHv1k3dX9981VjQEDn9J8t5VhULX6ADjWEWm"
        );
        assert_eq!(
            genesis.initial_witness_candidates[0]
                .block_signing_key
                .to_base58(),
            "BTS6ddMfqfkZfdHEbdnhfWvL61MCAteeC3PMDmkJQHZH9AFNJxEve"
        );

        // The dev account was appended.
        assert_eq!(genesis.initial_accounts[2].name, "devacct0");
        assert!(!genesis.initial_accounts[2].is_lifetime_member);
        assert_eq!(
            genesis.initial_accounts[2].owner_key.to_base58(),
            "BTS6m8M3hm1YaKUqGP2MXN9z6ncFvwiahffM41McaQrpChoSeSEHw"
        );
        assert_eq!(
            genesis.initial_accounts[2].active_key.to_base58(),
            "BTS6jtZjDu1sBkbm24SPFjjpox5oqc1B5PEPjMV8WAUvvMneFqMcE"
        );

        // The dev balance was appended, keyed by the address of the balance key.
        assert_eq!(genesis.initial_balances.len(), 2);
        assert_eq!(genesis.initial_balances[1].asset_symbol, "CORE");
        assert_eq!(genesis.initial_balances[1].amount, Safe::new(500));
        assert_eq!(
            genesis.initial_balances[1].owner.to_string(),
            "BTS2v9VQayf7y8xFC1Ym2JceN54nGH3pdeAH"
        );
        // The pre-existing balance is untouched.
        assert_eq!(genesis.initial_balances[0].amount, Safe::new(1000));
    }

    #[test]
    fn update_uses_the_configured_prefixes() {
        let mut genesis = parse_genesis("{}").unwrap();
        // The default witness count needs candidates, which this state has none of.
        genesis.initial_active_witnesses = 0;
        let options = GenesisUpdateOptions {
            dev_account_prefix: "acct-".to_string(),
            dev_key_prefix: "seed-".to_string(),
            dev_account_count: 1,
            ..sample_options()
        };
        // The seed is seed-owner-0, so the key is sha256("seed-owner-0").
        update_genesis(&mut genesis, &options, &DeterministicTestDeriver).unwrap();
        assert_eq!(genesis.initial_accounts[0].name, "acct-0");
        let expected = crate::ecc::seed_secret("seed-owner-0");
        assert_eq!(&genesis.initial_accounts[0].owner_key.key_data.0[1..], &expected);
    }

    #[test]
    fn the_witness_init_check_matches_the_cpp() {
        let mut genesis = parse_genesis(SAMPLE_JSON).unwrap();
        genesis.initial_witness_candidates[0].owner_name = "nathan".to_string();
        let error = update_genesis(&mut genesis, &sample_options(), &DeterministicTestDeriver)
            .unwrap_err();
        assert!(matches!(error, ToolError::ActiveWitnesses { count: 1 }));
        assert_eq!(
            error.to_string(),
            "need 1 init accounts as first entries in initial_active_witnesses"
        );
    }

    #[test]
    fn witness_indexing_is_checked_instead_of_undefined() {
        let mut genesis = parse_genesis(SAMPLE_JSON).unwrap();
        genesis.initial_active_witnesses = 5;
        assert!(matches!(
            update_genesis(&mut genesis, &sample_options(), &DeterministicTestDeriver),
            Err(ToolError::Genesis(_))
        ));

        let mut genesis = parse_genesis(SAMPLE_JSON).unwrap();
        genesis.initial_accounts.clear();
        // The C++ std::map::operator[] would insert index 0 and index an empty
        // vector.
        assert!(matches!(
            update_genesis(&mut genesis, &sample_options(), &DeterministicTestDeriver),
            Err(ToolError::Genesis(_))
        ));
    }

    #[test]
    fn a_missing_witness_account_name_uses_account_zero_like_the_cpp_map() {
        let mut genesis = parse_genesis(SAMPLE_JSON).unwrap();
        let witness = &mut genesis.initial_witness_candidates[0];
        witness.owner_name = "init0".to_string();
        // Remove init0 from the accounts but keep a first account: the map
        // lookup then inserts 0, so account 0 is updated.
        genesis.initial_accounts.remove(0);
        genesis.initial_active_witnesses = 1;
        update_genesis(&mut genesis, &sample_options(), &DeterministicTestDeriver).unwrap();
        assert_eq!(
            genesis.initial_accounts[0].owner_key.to_base58(),
            "BTS5LTY2j2jy4wZCNcpRPboSjg3vvZKWQhBMrMh5iSMwfhYfupUhc"
        );
    }

    #[test]
    fn output_formatting_is_deterministic_and_pretty() {
        let genesis = parse_genesis(SAMPLE_JSON).unwrap();
        let first = render_genesis(&genesis).unwrap();
        let second = render_genesis(&genesis).unwrap();
        assert_eq!(first, second);
        assert!(first.starts_with(
            "{\n  \"initial_timestamp\": \"2015-06-08T14:00:00\",\n  \"max_core_supply\": \"1000000000000000\",\n"
        ));
        assert!(first.contains("\"initial_accounts\": [{"));
        // fc stringifies large integers in this output format.
        assert!(first.contains("\"amount\": 1000"));
        assert!(first.ends_with('}'));
        assert!(!first.contains("\n\n"));
    }

    #[test]
    fn saves_and_reloads_a_genesis_file() {
        let genesis = parse_genesis(SAMPLE_JSON).unwrap();
        let path = temp_path("save.json");
        save_genesis(&genesis, &path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, render_genesis(&genesis).unwrap());
        assert_eq!(load_genesis(&path).unwrap(), genesis);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_genesis_file_is_an_error() {
        let path = temp_path("missing.json");
        assert!(matches!(
            load_genesis(&path),
            Err(ToolError::GenesisFile { .. })
        ));
    }

    #[test]
    fn run_updates_a_file() {
        let input = temp_path("run-in.json");
        let output_path = temp_path("run-out.json");
        std::fs::write(&input, SAMPLE_JSON).unwrap();
        let args = argv(&[
            "genesis_update",
            "-g",
            input.to_str().unwrap(),
            "-o",
            output_path.to_str().unwrap(),
            "--dev-account-count",
            "1",
        ]);
        let output = run(&args, &DeterministicTestDeriver);
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stdout, "");
        assert_eq!(
            output.stderr,
            format!(
                "update_genesis:  Reading genesis from file {}\n",
                input.display()
            )
        );
        let genesis = load_genesis(&output_path).unwrap();
        assert_eq!(genesis.initial_accounts.len(), 3);
        let _ = std::fs::remove_file(&input);
        let _ = std::fs::remove_file(&output_path);
    }

    #[test]
    fn run_help_prints_to_stdout_and_exits_one() {
        let output = run(&argv(&["genesis_update", "--help"]), &Secp256k1);
        assert_eq!(output.exit_code, 1);
        assert_eq!(output.stderr, "");
        assert!(output.stdout.starts_with("BitShares empty blocks:\n"));
        assert!(output.stdout.contains("-h [ --help ]"));
        assert!(output.stdout.contains("--genesis-json"));
        assert!(output.stdout.ends_with("\n\n"));
    }

    #[test]
    fn run_uses_the_real_secp256k1_deriver() {
        let input = temp_path("real-in.json");
        let output_path = temp_path("real-out.json");
        std::fs::write(&input, SAMPLE_JSON).unwrap();
        let args = argv(&[
            "genesis_update",
            "-g",
            input.to_str().unwrap(),
            "-o",
            output_path.to_str().unwrap(),
            "--dev-account-count",
            "1",
        ]);
        let output = run(&args, &Secp256k1);
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stdout, "");
        assert_eq!(
            output.stderr,
            format!("update_genesis:  Reading genesis from file {}\n", input.display())
        );
        let genesis = load_genesis(&output_path).unwrap();
        assert_eq!(genesis.initial_accounts.len(), 3);
        let secret = crate::ecc::seed_secret("devkey-owner-0");
        let expected = platform_crypto::ecc::PrivateKey::from_bytes(&secret)
            .unwrap()
            .get_public_key()
            .serialize();
        assert_eq!(genesis.initial_accounts[2].owner_key.key_data.0, expected);
        let _ = std::fs::remove_file(&input);
        let _ = std::fs::remove_file(&output_path);
    }
}
