//! Port of the `mode` enum and the `plugin_options` struct of
//! `libraries/plugins/elasticsearch/elasticsearch_plugin.cpp` (declared in the
//! plugin header).
//!
//! Every value keeps the C++ member initializer. [`ElasticsearchOptions::init`]
//! reads the options when present and keeps the C++ assertions, which the C++
//! raises as `FC_ASSERT` or `plugin_exception`.

use app_core::config_util::OptionsMap;
use app_core::plugin::PluginError;

/// `mode`: what the plugin does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// `only_save` (0): index operations, no queries.
    #[default]
    OnlySave = 0,
    /// `only_query` (1): serve history queries, do not index.
    OnlyQuery = 1,
    /// `all` (2): both.
    All = 2,
}

impl Mode {
    /// The C++ numeric value.
    pub fn value(self) -> u16 {
        self as u16
    }

    /// From the C++ numeric value; anything past `all` is the C++
    /// `"Elasticsearch mode not valid"` exception.
    pub fn from_u16(value: u16) -> Result<Mode, PluginError> {
        match value {
            0 => Ok(Mode::OnlySave),
            1 => Ok(Mode::OnlyQuery),
            2 => Ok(Mode::All),
            _ => Err(PluginError::assert("Elasticsearch mode not valid")),
        }
    }
}

/// `plugin_options`: the Elasticsearch connection and indexing options.
#[derive(Clone, Debug, PartialEq)]
pub struct ElasticsearchOptions {
    /// `elasticsearch_url`.
    pub elasticsearch_url: String,
    /// `auth`.
    pub auth: String,
    /// `bulk_replay`.
    pub bulk_replay: u32,
    /// `bulk_sync`.
    pub bulk_sync: u32,
    /// `index_prefix`.
    pub index_prefix: String,
    /// `max_mapping_depth`.
    pub max_mapping_depth: u16,
    /// `start_es_after_block`.
    pub start_es_after_block: u32,
    /// `visitor`.
    pub visitor: bool,
    /// `operation_object`.
    pub operation_object: bool,
    /// `operation_string`.
    pub operation_string: bool,
    /// `elasticsearch_mode`.
    pub elasticsearch_mode: Mode,
}

impl Default for ElasticsearchOptions {
    fn default() -> Self {
        ElasticsearchOptions {
            elasticsearch_url: "http://localhost:9200/".to_string(),
            auth: String::new(),
            bulk_replay: 10_000,
            bulk_sync: 100,
            index_prefix: "bitshares-".to_string(),
            max_mapping_depth: 20,
            start_es_after_block: 0,
            visitor: false,
            operation_object: true,
            operation_string: false,
            elasticsearch_mode: Mode::OnlySave,
        }
    }
}

impl ElasticsearchOptions {
    /// `init(options)`: read the options and check them.
    pub fn init(&mut self, options: &OptionsMap) -> Result<(), PluginError> {
        if let Some(value) = options.get::<String>("elasticsearch-node-url")? {
            self.elasticsearch_url = value;
        }
        if let Some(value) = options.get::<String>("elasticsearch-basic-auth")? {
            self.auth = value;
        }
        if let Some(value) = options.get::<u32>("elasticsearch-bulk-replay")? {
            self.bulk_replay = value;
        }
        if let Some(value) = options.get::<u32>("elasticsearch-bulk-sync")? {
            self.bulk_sync = value;
        }
        if let Some(value) = options.get::<String>("elasticsearch-index-prefix")? {
            self.index_prefix = value;
        }
        if let Some(value) = options.get::<u32>("elasticsearch-max-mapping-depth")? {
            self.max_mapping_depth = u16::try_from(value).map_err(|_| {
                PluginError::assert(format!(
                    "elasticsearch-max-mapping-depth {value} does not fit a uint16_t"
                ))
            })?;
        }
        if let Some(value) = options.get::<u32>("elasticsearch-start-es-after-block")? {
            self.start_es_after_block = value;
        }
        if let Some(value) = options.get::<bool>("elasticsearch-visitor")? {
            self.visitor = value;
        }
        if let Some(value) = options.get::<bool>("elasticsearch-operation-object")? {
            self.operation_object = value;
        }
        if let Some(value) = options.get::<bool>("elasticsearch-operation-string")? {
            self.operation_string = value;
        }

        if self.max_mapping_depth < 2 {
            return Err(PluginError::assert(
                "The minimum value of elasticsearch-max-mapping-depth is 2",
            ));
        }

        let mut es_mode = self.elasticsearch_mode.value();
        if let Some(value) = options.get::<u32>("elasticsearch-mode")? {
            if value > u16::MAX as u32 {
                return Err(PluginError::assert("Elasticsearch mode not valid"));
            }
            es_mode = value as u16;
        }
        self.elasticsearch_mode = Mode::from_u16(es_mode)?;

        if self.elasticsearch_mode == Mode::All && !self.operation_string {
            return Err(PluginError::assert(
                "If elasticsearch-mode is set to all then elasticsearch-operation-string need to be true",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use util_misc::program_options::{parse_command_line, OptionSpec, OptionsDescription};

    fn description() -> OptionsDescription {
        let mut description = OptionsDescription::default();
        for name in [
            "elasticsearch-node-url",
            "elasticsearch-basic-auth",
            "elasticsearch-bulk-replay",
            "elasticsearch-bulk-sync",
            "elasticsearch-index-prefix",
            "elasticsearch-max-mapping-depth",
            "elasticsearch-start-es-after-block",
            "elasticsearch-visitor",
            "elasticsearch-operation-object",
            "elasticsearch-operation-string",
            "elasticsearch-mode",
        ] {
            description = description.add_option(OptionSpec::value(name));
        }
        description
    }

    fn options(arguments: &[&str]) -> OptionsMap {
        let args: Vec<String> = arguments.iter().map(|argument| argument.to_string()).collect();
        let parsed = parse_command_line(&args, &description()).unwrap();
        OptionsMap::with_command_line(parsed)
    }

    #[test]
    fn defaults_match_the_cpp() {
        let options = ElasticsearchOptions::default();
        assert_eq!(options.elasticsearch_url, "http://localhost:9200/");
        assert_eq!(options.auth, "");
        assert_eq!(options.bulk_replay, 10000);
        assert_eq!(options.bulk_sync, 100);
        assert_eq!(options.index_prefix, "bitshares-");
        assert_eq!(options.max_mapping_depth, 20);
        assert_eq!(options.start_es_after_block, 0);
        assert!(!options.visitor);
        assert!(options.operation_object);
        assert!(!options.operation_string);
        assert_eq!(options.elasticsearch_mode, Mode::OnlySave);
    }

    #[test]
    fn mode_has_the_cpp_numbers() {
        assert_eq!(Mode::OnlySave.value(), 0);
        assert_eq!(Mode::OnlyQuery.value(), 1);
        assert_eq!(Mode::All.value(), 2);
        assert_eq!(Mode::from_u16(0).unwrap(), Mode::OnlySave);
        assert_eq!(Mode::from_u16(2).unwrap(), Mode::All);
        assert!(Mode::from_u16(3).is_err());
        assert_eq!(Mode::default(), Mode::OnlySave);
    }

    #[test]
    fn init_reads_every_option() {
        let options = options(&[
            "witness_node",
            "--elasticsearch-node-url",
            "http://es:9200/",
            "--elasticsearch-basic-auth",
            "user:pass",
            "--elasticsearch-bulk-replay",
            "7",
            "--elasticsearch-bulk-sync",
            "3",
            "--elasticsearch-index-prefix",
            "custom-",
            "--elasticsearch-max-mapping-depth",
            "12",
            "--elasticsearch-start-es-after-block",
            "9",
            "--elasticsearch-visitor",
            "true",
            "--elasticsearch-operation-object",
            "false",
            "--elasticsearch-operation-string",
            "true",
            "--elasticsearch-mode",
            "2",
        ]);
        let mut parsed = ElasticsearchOptions::default();
        parsed.init(&options).unwrap();
        assert_eq!(parsed.elasticsearch_url, "http://es:9200/");
        assert_eq!(parsed.auth, "user:pass");
        assert_eq!(parsed.bulk_replay, 7);
        assert_eq!(parsed.bulk_sync, 3);
        assert_eq!(parsed.index_prefix, "custom-");
        assert_eq!(parsed.max_mapping_depth, 12);
        assert_eq!(parsed.start_es_after_block, 9);
        assert!(parsed.visitor);
        assert!(!parsed.operation_object);
        assert!(parsed.operation_string);
        assert_eq!(parsed.elasticsearch_mode, Mode::All);
    }

    #[test]
    fn init_rejects_the_cpp_invalid_values() {
        // The mapping depth must be at least 2.
        let mut parsed = ElasticsearchOptions::default();
        let error = parsed
            .init(&options(&["witness_node", "--elasticsearch-max-mapping-depth", "1"]))
            .unwrap_err();
        assert!(error.to_string().contains("minimum value"));

        // The mode must be 0, 1 or 2.
        let mut parsed = ElasticsearchOptions::default();
        let error = parsed
            .init(&options(&["witness_node", "--elasticsearch-mode", "3"]))
            .unwrap_err();
        assert!(error.to_string().contains("Elasticsearch mode not valid"));

        // mode all needs the operation string.
        let mut parsed = ElasticsearchOptions::default();
        let error = parsed
            .init(&options(&["witness_node", "--elasticsearch-mode", "2"]))
            .unwrap_err();
        assert!(error.to_string().contains("operation-string"));

        // With it, mode all is accepted.
        let mut parsed = ElasticsearchOptions::default();
        parsed
            .init(&options(&[
                "witness_node",
                "--elasticsearch-mode",
                "2",
                "--elasticsearch-operation-string",
                "true",
            ]))
            .unwrap();
        assert_eq!(parsed.elasticsearch_mode, Mode::All);
    }

    #[test]
    fn init_without_options_changes_nothing() {
        let mut parsed = ElasticsearchOptions::default();
        parsed.init(&OptionsMap::new()).unwrap();
        assert_eq!(parsed, ElasticsearchOptions::default());
    }
}
