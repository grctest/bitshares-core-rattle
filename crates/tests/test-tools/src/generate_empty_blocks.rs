//! Port of `tests/generate_empty_blocks/main.cpp`.
//!
//! The C++ is a program, not a Boost test. It parses options, opens (or
//! creates) a database in a data directory, generates empty blocks while
//! skipping a percentage of slots derived from each block's digest, and
//! checks that the witness schedule rotates when no slot is skipped.
//!
//! The option parsing and the block loop are ported. Two parts are not:
//!
//! - **Genesis input.** `--genesis-json` / `--genesis-time` are parsed but
//!   the standalone block loop currently runs on the parity fixture's test
//!   genesis ([`DatabaseFixture`]), which already opens a database with a
//!   witness schedule; `app-core` does provide `create_example_genesis`.
//! - **Persistence across runs.** `--data-dir` is parsed, but the fixture owns
//!   a scratch directory for the lifetime of one run, where the C++ reopens
//!   the same directory on later invocations.

use std::path::PathBuf;

use chain_core::database::Database;
use parity_vectors::database_fixture::DatabaseFixture;
use protocol::core::block::SignedBlock;
use protocol::types::hash_types::DigestType;
use util_misc::program_options::{
    parse_command_line, OptionSpec, OptionsDescription, VariablesMap,
};

/// The parsed command line, with the C++ option defaults.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// `--data-dir`.
    pub data_dir: PathBuf,
    /// `--genesis-json`, when given.
    pub genesis_json: Option<PathBuf>,
    /// `--genesis-time` (0 means "use the value from the file/example").
    pub genesis_time: u32,
    /// `--num-blocks`.
    pub num_blocks: u32,
    /// `--miss-rate`, a percentage.
    pub miss_rate: u32,
    /// `--verbose`.
    pub verbose: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            data_dir: PathBuf::from("empty_blocks_data_dir"),
            genesis_json: None,
            genesis_time: 0,
            num_blocks: 1_000_000,
            miss_rate: 3,
            verbose: false,
        }
    }
}

/// The C++ `cli_options`.
pub fn options_description() -> OptionsDescription {
    OptionsDescription::new("BitShares empty blocks")
        .add_option(
            OptionSpec::flag("help")
                .short('h')
                .describe("Print this help message and exit."),
        )
        .add_option(
            OptionSpec::value("data-dir")
                .describe("Directory containing generator database")
                .default_value("empty_blocks_data_dir"),
        )
        .add_option(
            OptionSpec::value("genesis-json")
                .short('g')
                .describe("File to read genesis state from"),
        )
        .add_option(
            OptionSpec::value("genesis-time")
                .short('t')
                .describe("Timestamp for genesis state (0=use value from file/example)")
                .default_value("0"),
        )
        .add_option(
            OptionSpec::value("num-blocks")
                .short('n')
                .describe("Number of blocks to generate")
                .default_value("1000000"),
        )
        .add_option(
            OptionSpec::value("miss-rate")
                .short('r')
                .describe("Percentage of blocks to miss")
                .default_value("3"),
        )
        .add_option(
            OptionSpec::flag("verbose")
                .short('v')
                .describe("Enter verbose mode"),
        )
}

/// Parse `argv` into a [`Config`], or `Ok(None)` when `--help` was given
/// (the C++ prints the options and returns 0).
pub fn parse_config(args: &[String]) -> Result<Option<Config>, String> {
    let options: VariablesMap =
        parse_command_line(args, &options_description()).map_err(|error| error.to_string())?;
    if options.count("help") > 0 {
        return Ok(None);
    }
    let mut config = Config {
        data_dir: options
            .get::<PathBuf>("data-dir")
            .map_err(|error| error.to_string())?
            .unwrap_or_else(|| Config::default().data_dir),
        genesis_json: options
            .get::<PathBuf>("genesis-json")
            .map_err(|error| error.to_string())?,
        genesis_time: options
            .get::<u32>("genesis-time")
            .map_err(|error| error.to_string())?
            .unwrap_or(0),
        num_blocks: options
            .get::<u32>("num-blocks")
            .map_err(|error| error.to_string())?
            .unwrap_or(1_000_000),
        miss_rate: options
            .get::<u32>("miss-rate")
            .map_err(|error| error.to_string())?
            .unwrap_or(3),
        verbose: options.count("verbose") > 0,
    };
    if config.data_dir.is_relative() {
        let current = std::env::current_dir().map_err(|error| error.to_string())?;
        config.data_dir = current.join(&config.data_dir);
    }
    Ok(Some(config))
}

/// What one run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunStats {
    /// Blocks produced (the C++ generates `num_blocks - 1`).
    pub blocks_generated: u32,
    /// Slots skipped because the digest said the witness missed.
    pub missed: u64,
}

/// The four 64-bit words of a block digest, as `fc::sha256::_hash` holds
/// them on the little-endian x86-64 target: each 8-byte chunk is one word.
pub fn digest_words(digest: &DigestType) -> [u64; 4] {
    let bytes = digest.as_bytes();
    let mut words = [0u64; 4];
    for (index, word) in words.iter_mut().enumerate() {
        let mut chunk = [0u8; 8];
        chunk.copy_from_slice(&bytes[index * 8..index * 8 + 8]);
        *word = u64::from_le_bytes(chunk);
    }
    words
}

/// The number of slots to miss for one block: the C++ loop
///
/// ```text
/// slot = 1;
/// while(true) {
///    if( (rand % 100) < miss_rate ) {
///       slot++;
///       rand = (rand/100) ^ h._hash[slot&3].value();
///       missed++;
///    }
///    else break;
/// }
/// ```
///
/// As in the C++, a digest can in principle keep the loop going; with a
/// sane `miss_rate` (< 100) the probability of that is vanishing.
pub fn missed_slots(digest: &DigestType, miss_rate: u32) -> u32 {
    let words = digest_words(digest);
    let mut slot = 1u32;
    let mut rand = words[0];
    let mut missed = 0u32;
    loop {
        if rand % 100 < u64::from(miss_rate) {
            slot += 1;
            rand = (rand / 100) ^ words[(slot & 3) as usize];
            missed += 1;
        } else {
            break;
        }
    }
    missed
}

/// The C++ main loop after the database is open.
///
/// `num_blocks` is the C++ value: the loop runs `1..num_blocks`, so it
/// produces `num_blocks - 1` blocks. `miss_rate` is a percentage.
pub fn generate_empty_blocks(
    fixture: &mut DatabaseFixture,
    num_blocks: u32,
    miss_rate: u32,
    verbose: bool,
) -> RunStats {
    let key = fixture.init_account_priv_key.clone();
    let mut stats = RunStats::default();
    let mut slot = 1u32;
    for i in 1..num_blocks {
        let block: SignedBlock = fixture
            .try_generate_block_with(Database::SKIP_NOTHING, &key, slot - 1)
            .unwrap_or_else(|error| panic!("cannot generate block {i}: {error}"));
        stats.blocks_generated += 1;
        // FC_ASSERT( db.head_block_id() == b.id() );
        assert_eq!(
            fixture.db.head_block_id(),
            block.header.id().expect("the block id packs")
        );
        let missed = missed_slots(&block.header.digest().expect("the digest packs"), miss_rate);
        slot = 1 + missed;
        stats.missed += u64::from(missed);

        let prev_witness = block.header.header.witness;
        let cur_witness = fixture
            .db
            .get_scheduled_witness(1)
            .expect("the witness schedule has a slot 1");
        if verbose {
            println!("block {i}: prev witness {prev_witness:?}, next witness {cur_witness:?}");
        }
        // if( slot == 1 ) FC_ASSERT( cur_witness != prev_witness );
        if slot == 1 {
            assert_ne!(cur_witness, prev_witness);
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn default_options() {
        let config = parse_config(&argv(&["empty_blocks"])).unwrap().unwrap();
        let expected = Config {
            data_dir: std::env::current_dir().unwrap().join("empty_blocks_data_dir"),
            genesis_json: None,
            genesis_time: 0,
            num_blocks: 1_000_000,
            miss_rate: 3,
            verbose: false,
        };
        assert_eq!(config, expected);
    }

    #[test]
    fn command_line_overrides() {
        let config = parse_config(&argv(&[
            "empty_blocks",
            "--num-blocks",
            "10",
            "-r",
            "5",
            "-v",
            "-g",
            "/tmp/genesis.json",
            "-t",
            "123",
            "--data-dir=/tmp/data",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(
            config,
            Config {
                data_dir: PathBuf::from("/tmp/data"),
                genesis_json: Some(PathBuf::from("/tmp/genesis.json")),
                genesis_time: 123,
                num_blocks: 10,
                miss_rate: 5,
                verbose: true,
            }
        );
    }

    #[test]
    fn help_prints_and_exits() {
        assert_eq!(parse_config(&argv(&["empty_blocks", "--help"])), Ok(None));
        let text = options_description().help_text();
        for option in ["--help", "--data-dir", "--genesis-json", "--genesis-time",
                       "--num-blocks", "--miss-rate", "--verbose"] {
            assert!(text.contains(option), "{option} missing from {text}");
        }
    }

    #[test]
    fn unknown_option_is_an_error() {
        assert!(parse_config(&argv(&["empty_blocks", "--nope"])).is_err());
    }

    #[test]
    fn missed_slot_count_follows_the_block_digest() {
        // A digest is four little-endian words; craft them so the loop stops.
        fn digest_from_words(words: [u64; 4]) -> DigestType {
            let mut bytes = [0u8; 32];
            for (index, word) in words.iter().enumerate() {
                bytes[index * 8..index * 8 + 8].copy_from_slice(&word.to_le_bytes());
            }
            DigestType::from_bytes(bytes)
        }

        // rand = 5: 5 % 100 = 5 is not below 3.
        assert_eq!(missed_slots(&digest_from_words([5, 250, 0, 0]), 3), 0);
        // rand = 0 misses; then 0/100 ^ words[2] = 0 keeps missing; slot 3 uses
        // words[3] = 0; slot 4 uses words[0] = 0; slot 5 uses words[1] = 250,
        // and 250 % 100 = 50 stops. Four misses.
        assert_eq!(missed_slots(&digest_from_words([0, 250, 0, 0]), 3), 4);
        // Two misses: 0 -> 1 (words[2] = 1), then 1/100 ^ words[3] = 250 stops.
        assert_eq!(missed_slots(&digest_from_words([0, 0, 1, 250]), 3), 2);
        // A miss rate of 0 never misses.
        assert_eq!(missed_slots(&digest_from_words([0, 0, 0, 0]), 0), 0);
    }

    #[test]
    fn generates_empty_blocks_with_rotating_witnesses() {
        let mut fixture = DatabaseFixture::new();
        let stats = generate_empty_blocks(&mut fixture, 20, 3, false);
        // The C++ loop is `for( i = 1; i < num_blocks; ++i )`.
        assert_eq!(stats.blocks_generated, 19);
        assert_eq!(fixture.db.head_block_num(), 20);
        // Every block was checked against the head id and the witness rule
        // inside the loop; the missed count is only printed in the C++.
        println!("generated {} blocks, missed {} slots", stats.blocks_generated, stats.missed);
    }
}
