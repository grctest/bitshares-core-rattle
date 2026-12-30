//! Genesis loading: `initialize_genesis_state()` and the database's genesis
//! loader.
//!
//! In the C++ the application installs `[this]() { return
//! initialize_genesis_state(); }` as the loader that `database::open` calls
//! for a fresh database, and `database::open` runs `init_genesis` on the
//! returned state.
//!
//! In the port, [`app_core::application::Application::initialize_genesis_state`]
//! is the same `initialize_genesis_state` (it reads `genesis-json`, applies
//! `genesis-timestamp` and `dbg-init-key`, and otherwise uses the embedded
//! egenesis), and the loader calls
//! [`chain_genesis::db_genesis::init_genesis`] on the database.
//!
//! ## Why the state is computed before startup
//!
//! `Application::initialize_genesis_state` borrows the application, and
//! `Application::startup` keeps that borrow while `database::open` calls the
//! genesis loader (`app-core`'s `open_chain_database`). A loader that called
//! back into the application would hit "RefCell already mutably borrowed".
//! [`prepare_genesis_loader`] therefore computes the state first - but only
//! when the chain directory does not exist yet, because that is the only case
//! in which the C++ loader runs at all. For an existing data directory the
//! installed loader reports that it cannot prepare the genesis instead of
//! touching the application.

use std::path::Path;

use app_core::application::{Application, GenesisLoader};
use chain_core::database::ChainError;
use chain_genesis::genesis_state::GenesisState;

use crate::error::NodeWitnessError;

/// `application_impl::initialize_genesis_state()`: the genesis state from
/// `genesis-json` or the embedded egenesis, with the debug modifications.
pub fn load_genesis_state(app: &Application) -> Result<GenesisState, NodeWitnessError> {
    app.initialize_genesis_state()
        .map_err(NodeWitnessError::Application)
}

/// The genesis loader `application_impl::open_chain_database` installs.
///
/// See the module docs for the eager computation and its limits.
pub fn prepare_genesis_loader(
    app: &Application,
    data_dir: &Path,
) -> Result<GenesisLoader, NodeWitnessError> {
    if data_dir.join("blockchain").exists() {
        return Ok(Box::new(|_database| {
            Err(ChainError::Chain(
                "the genesis loader was called for an existing chain directory (a database \
                 version change or --resync-blockchain can wipe it); this port prepares the \
                 genesis before startup and only for a fresh data directory"
                    .to_string(),
            ))
        }));
    }

    let genesis = load_genesis_state(app)?;
    Ok(Box::new(move |database| {
        chain_genesis::db_genesis::init_genesis(database, &genesis).map(|_| ())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;

    use app_core::config_util::{load_configuration_options, OptionsMap};
    use chain_core::database::Database;
    use util_misc::program_options::OptionsDescription;

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "node-witness-genesis-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// An initialized application in `dir`, with `config.ini` as given.
    fn initialized_app(dir: &Path, config: &str) -> Application {
        std::fs::write(dir.join("config.ini"), config).unwrap();
        let app = Application::new();
        let mut cli = OptionsDescription::default();
        let mut cfg = OptionsDescription::default();
        app.set_program_options(&mut cli, &mut cfg);
        let mut options = OptionsMap::new();
        load_configuration_options(dir, &cfg, &mut options).unwrap();
        app.initialize(dir, options).unwrap();
        app
    }

    #[test]
    fn the_embedded_genesis_is_available_without_external_files() {
        let dir = temp_dir("embedded");
        let app = initialized_app(&dir, "");
        // The compressed full genesis is embedded in the binary; no external
        // genesis.json is required for the full variant.
        assert!(chain_genesis::egenesis::EgenesisKind::Full.genesis_json_is_available());
        assert_eq!(chain_genesis::egenesis::GENESIS_JSON_LENGTH, 37_669_852);
        assert!(!chain_genesis::egenesis::GENESIS_JSON_ZLIB_BASE64_CHUNKS.is_empty());
        let _ = (&app, dir);
    }

    #[test]
    fn isolated_mainnet_genesis_uses_the_embedded_payload_without_external_files() {
        use chain_genesis::egenesis::{
            compute_egenesis_json, find_egenesis_json_in, get_egenesis_chain_id,
            get_egenesis_json_hash, EgenesisKind, GENESIS_JSON_ENV, GENESIS_JSON_LENGTH,
        };
        use protocol::types::hash_types::Sha256;

        let dir = temp_dir("isolated-mainnet");
        // Nest below the workspace ancestors so no repository genesis.json is
        // reachable, and clear the override variable for this process.
        let root = dir.join("isolated/root");
        std::fs::create_dir_all(&root).unwrap();
        let previous = std::env::var(GENESIS_JSON_ENV).ok();
        // SAFETY: no other test in this crate sets or relies on the variable.
        unsafe {
            std::env::remove_var(GENESIS_JSON_ENV);
        }
        assert!(find_egenesis_json_in(&root).is_none());
        let json = compute_egenesis_json(EgenesisKind::Full);
        if let Some(previous) = previous {
            // SAFETY: as above.
            unsafe {
                std::env::set_var(GENESIS_JSON_ENV, previous);
            }
        }
        assert_eq!(json.len(), GENESIS_JSON_LENGTH);
        assert_eq!(
            Sha256::hash(json.as_bytes()),
            get_egenesis_json_hash(EgenesisKind::Full)
        );
        assert_eq!(
            get_egenesis_chain_id(EgenesisKind::Full).to_hex(),
            "4018d7844c78f6a6c41c6a552b898022310fc5dec06da467ee7905a8dad512c8"
        );
        // The full mainnet parse/apply is the ignored long test below; the
        // loader's apply path is covered by `a_valid_genesis_is_applied_to_the_database`.
    }

    #[test]
    #[ignore = "parses the 37 MB mainnet genesis (~10 s host, over the default Rattle test timeout)"]
    fn the_mainnet_egenesis_json_is_found_and_loaded_at_runtime() {
        let dir = temp_dir("mainnet");
        let app = initialized_app(&dir, "");
        let genesis = load_genesis_state(&app).unwrap();
        // The authoritative mainnet genesis is embedded in the binary.
        assert_eq!(
            genesis.initial_chain_id.to_hex(),
            "4018d7844c78f6a6c41c6a552b898022310fc5dec06da467ee7905a8dad512c8"
        );
        assert_eq!(
            chain_genesis::egenesis::compute_egenesis_json(
                chain_genesis::egenesis::EgenesisKind::Full
            )
            .len(),
            chain_genesis::egenesis::GENESIS_JSON_LENGTH
        );
    }

    #[test]
    #[ignore = "applies the 37 MB mainnet genesis to a fresh Database (~1 minute)"]
    fn the_mainnet_genesis_is_applied_to_a_fresh_database() {
        let dir = temp_dir("mainnet-apply");
        let app = initialized_app(&dir, "");
        let loader = prepare_genesis_loader(&app, &dir).unwrap();
        let mut database = Database::new();
        loader(&mut database).unwrap();
        assert_eq!(
            database.get_chain_properties().chain_id.to_hex(),
            "4018d7844c78f6a6c41c6a552b898022310fc5dec06da467ee7905a8dad512c8"
        );
        // The initial active witnesses and genesis accounts exist.
        assert!(!database.get_global_properties().active_witnesses.is_empty());
    }

    #[test]
    fn a_genesis_json_option_is_loaded() {
        let dir = temp_dir("json");
        let genesis_path = dir.join("genesis.json");
        std::fs::write(&genesis_path, "{}").unwrap();
        let app = initialized_app(&dir, &format!("genesis-json = {}\n", genesis_path.display()));
        let genesis = load_genesis_state(&app).unwrap();
        assert_ne!(genesis.initial_chain_id, Default::default());
    }

    #[test]
    fn a_malformed_genesis_json_is_an_error() {
        let dir = temp_dir("bad-json");
        let genesis_path = dir.join("genesis.json");
        std::fs::write(&genesis_path, "not json").unwrap();
        let app = initialized_app(&dir, &format!("genesis-json = {}\n", genesis_path.display()));
        assert!(load_genesis_state(&app).is_err());
    }

    #[test]
    fn a_fresh_directory_prepares_the_loader() {
        let dir = temp_dir("fresh");
        let genesis_path = dir.join("genesis.json");
        std::fs::write(&genesis_path, "{}").unwrap();
        let app = initialized_app(&dir, &format!("genesis-json = {}\n", genesis_path.display()));

        let loader = prepare_genesis_loader(&app, &dir).unwrap();
        let mut database = Database::new();
        // An empty JSON object has no timestamp, so the C++ validation rejects it.
        let error = loader(&mut database).unwrap_err();
        assert!(
            error.to_string().contains("Must initialize genesis timestamp"),
            "{error}"
        );
    }

    #[test]
    fn a_valid_genesis_is_applied_to_the_database() {
        use fc_base::variant::ToVariant;

        let dir = temp_dir("valid");
        let genesis_path = dir.join("genesis.json");
        let state = app_core::application::create_example_genesis();
        let variant = state.to_variant(20).unwrap();
        fc_io::json::save_to_file(&variant, &genesis_path).unwrap();
        let app = initialized_app(&dir, &format!("genesis-json = {}\n", genesis_path.display()));

        let loader = prepare_genesis_loader(&app, &dir).unwrap();
        let mut database = Database::new();
        loader(&mut database).unwrap();

        // The global property object is the first thing init_genesis creates
        // with a fixed id; reading it back is the applied marker.
        let _ = database.get_global_properties();
        // The application hashed the genesis file into the chain id.
        assert_ne!(database.get_chain_properties().chain_id, Default::default());
    }

    #[test]
    fn an_existing_directory_does_not_compute_the_genesis() {
        let dir = temp_dir("existing");
        std::fs::create_dir_all(dir.join("blockchain")).unwrap();
        // No genesis-json: computing the state would fail on the placeholder
        // egenesis, but the loader is not prepared for an existing directory.
        let app = initialized_app(&dir, "");
        let loader = prepare_genesis_loader(&app, &dir).unwrap();
        let mut database = Database::new();
        let error = loader(&mut database).unwrap_err();
        assert!(
            error.to_string().contains("existing chain directory"),
            "{error}"
        );
    }
}
