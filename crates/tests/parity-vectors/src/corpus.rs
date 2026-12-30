//! The generic parity corpus format and its differential runner.
//!
//! A corpus is a JSONL file: one JSON object per line, each recording one
//! input, the output the C++ oracle produced for it (or the error it threw),
//! and enough metadata to find the case again later.
//!
//! ```json
//! {"id":"transfer-001","subsystem":"chain.transfer","input_hex":"0102","expected_output_hex":"0304","expected_error":""}
//! ```
//!
//! | Field | Meaning |
//! |---|---|
//! | `id` | Unique case name; the diff keys on it |
//! | `subsystem` | The area under test, such as `fc.io.raw` or `chain.transfer` |
//! | `input_hex` | The input bytes, lowercase or uppercase hex |
//! | `expected_output_hex` | The oracle's output bytes, when it succeeded |
//! | `expected_error` | The oracle's error text, when it failed |
//!
//! A record normally has exactly one of `expected_output_hex` and
//! `expected_error`, but the format does not enforce it: a case may have
//! neither (still being recorded) and the diff treats each field on its own.
//! Missing optional fields read as `None`, and an empty string is `Some("")`,
//! so an empty error text and no error text stay distinguishable.
//!
//! The JSON is parsed with [`fc_io::json`], the port of fc's own parser, so a
//! corpus written by the C++ oracle reads the same here.

use std::fmt;
use std::path::Path;

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;

/// The fields of one parity record, in file order.
pub const FIELDS: [&str; 5] = [
    "id",
    "subsystem",
    "input_hex",
    "expected_output_hex",
    "expected_error",
];

/// One line of a parity corpus.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParityRecord {
    /// Unique case name.
    pub id: String,
    /// The area under test.
    pub subsystem: String,
    /// The input bytes, as hex.
    pub input_hex: String,
    /// The oracle's output bytes, as hex, when it succeeded.
    pub expected_output_hex: Option<String>,
    /// The oracle's error text, when it failed.
    pub expected_error: Option<String>,
}

impl ParityRecord {
    /// A record with only the required fields.
    pub fn new(id: impl Into<String>, subsystem: impl Into<String>, input_hex: impl Into<String>) -> Self {
        ParityRecord {
            id: id.into(),
            subsystem: subsystem.into(),
            input_hex: input_hex.into(),
            expected_output_hex: None,
            expected_error: None,
        }
    }

    /// A record whose oracle succeeded.
    pub fn with_output(
        id: impl Into<String>,
        subsystem: impl Into<String>,
        input_hex: impl Into<String>,
        output_hex: impl Into<String>,
    ) -> Self {
        ParityRecord {
            expected_output_hex: Some(output_hex.into()),
            ..ParityRecord::new(id, subsystem, input_hex)
        }
    }

    /// A record whose oracle threw.
    pub fn with_error(
        id: impl Into<String>,
        subsystem: impl Into<String>,
        input_hex: impl Into<String>,
        error: impl Into<String>,
    ) -> Self {
        ParityRecord {
            expected_error: Some(error.into()),
            ..ParityRecord::new(id, subsystem, input_hex)
        }
    }

    /// The checks that need more than JSON syntax: a non-empty id and
    /// subsystem, and even-length hex in every hex field.
    pub fn validate(&self) -> Result<(), CorpusError> {
        if self.id.is_empty() {
            return Err(CorpusError::Invalid("id is empty".to_string()));
        }
        if self.subsystem.is_empty() {
            return Err(CorpusError::Invalid(format!(
                "record '{}': subsystem is empty",
                self.id
            )));
        }
        check_hex(&self.id, "input_hex", &self.input_hex)?;
        if let Some(output) = &self.expected_output_hex {
            check_hex(&self.id, "expected_output_hex", output)?;
        }
        Ok(())
    }

    /// The JSON object for this record.
    pub fn to_variant(&self) -> Variant {
        let mut object = MutableVariantObject::new();
        object.push("id", Variant::String(self.id.clone()));
        object.push("subsystem", Variant::String(self.subsystem.clone()));
        object.push("input_hex", Variant::String(self.input_hex.clone()));
        if let Some(output) = &self.expected_output_hex {
            object.push("expected_output_hex", Variant::String(output.clone()));
        }
        if let Some(error) = &self.expected_error {
            object.push("expected_error", Variant::String(error.clone()));
        }
        Variant::Object(object.into_object())
    }

    /// Read a record from a JSON object.
    ///
    /// `id`, `subsystem` and `input_hex` are required; the two expected
    /// fields are optional, and a JSON `null` reads as absent. Unknown
    /// members are ignored, as `fc::variant` conversion does.
    pub fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, CorpusError> {
        let object = value.get_object().map_err(CorpusError::Variant)?;
        let required = |name: &str| -> Result<String, CorpusError> {
            match object.get(name) {
                Some(item) => String::from_variant(item, max_depth).map_err(CorpusError::Variant),
                None => Err(CorpusError::MissingField(name.to_string())),
            }
        };
        let optional = |name: &str| -> Result<Option<String>, CorpusError> {
            match object.get(name) {
                None => Ok(None),
                Some(Variant::Null) => Ok(None),
                Some(item) => String::from_variant(item, max_depth)
                    .map(Some)
                    .map_err(CorpusError::Variant),
            }
        };
        Ok(ParityRecord {
            id: required("id")?,
            subsystem: required("subsystem")?,
            input_hex: required("input_hex")?,
            expected_output_hex: optional("expected_output_hex")?,
            expected_error: optional("expected_error")?,
        })
    }

    /// One JSONL line, without the newline.
    pub fn to_json(&self) -> String {
        // The variant writer never fails on a hand-built object.
        json::to_string(&self.to_variant()).expect("a record serializes")
    }

    /// Parse one JSONL line.
    pub fn from_json(line: &str) -> Result<Self, CorpusError> {
        let variant = json::from_string(line).map_err(CorpusError::Json)?;
        ParityRecord::from_variant(&variant, 20)
    }
}

impl ToVariant for ParityRecord {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(ParityRecord::to_variant(self))
    }
}

/// Check that a hex field has an even length and only hex digits.
fn check_hex(id: &str, field: &str, text: &str) -> Result<(), CorpusError> {
    if text.len() % 2 != 0 {
        return Err(CorpusError::Invalid(format!(
            "record '{id}': {field} has an odd length ({})",
            text.len()
        )));
    }
    if let Some(bad) = text.chars().find(|c| !c.is_ascii_hexdigit()) {
        return Err(CorpusError::Invalid(format!(
            "record '{id}': {field} contains '{bad}', which is not a hex digit"
        )));
    }
    Ok(())
}

/// Everything that can go wrong reading or writing a corpus.
#[derive(Debug)]
pub enum CorpusError {
    /// A JSON syntax error, from [`fc_io::json`].
    Json(json::Error),
    /// A JSON value of the wrong shape.
    Variant(VariantError),
    /// A required member is absent.
    MissingField(String),
    /// A record failed [`ParityRecord::validate`].
    Invalid(String),
    /// A file could not be read or written.
    Io(std::io::Error),
}

impl fmt::Display for CorpusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CorpusError::Json(error) => write!(f, "invalid corpus JSON: {error}"),
            CorpusError::Variant(error) => write!(f, "invalid corpus value: {error:?}"),
            CorpusError::MissingField(field) => write!(f, "missing required field '{field}'"),
            CorpusError::Invalid(message) => write!(f, "invalid corpus record: {message}"),
            CorpusError::Io(error) => write!(f, "corpus I/O error: {error}"),
        }
    }
}

impl std::error::Error for CorpusError {}

impl From<std::io::Error> for CorpusError {
    fn from(error: std::io::Error) -> Self {
        CorpusError::Io(error)
    }
}

/// Parse a whole JSONL document. Blank lines and lines whose first
/// non-space character is `#` are skipped, so a corpus can be annotated.
/// The error names the 1-based line number.
pub fn parse_jsonl(text: &str) -> Result<Vec<ParityRecord>, CorpusError> {
    let mut records = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let record = ParityRecord::from_json(trimmed).map_err(|error| match error {
            CorpusError::Json(inner) => CorpusError::Invalid(format!(
                "line {}: {inner}",
                number + 1
            )),
            other => CorpusError::Invalid(format!("line {}: {other}", number + 1)),
        })?;
        records.push(record);
    }
    Ok(records)
}

/// Write records as JSONL, one line each with a trailing newline.
pub fn to_jsonl(records: &[ParityRecord]) -> String {
    let mut text = String::new();
    for record in records {
        text.push_str(&record.to_json());
        text.push('\n');
    }
    text
}

/// Read a corpus file.
pub fn load(path: &Path) -> Result<Vec<ParityRecord>, CorpusError> {
    parse_jsonl(&std::fs::read_to_string(path)?)
}

/// Write a corpus file, replacing it.
pub fn save(path: &Path, records: &[ParityRecord]) -> Result<(), CorpusError> {
    std::fs::write(path, to_jsonl(records))?;
    Ok(())
}

/// One difference between the expected and the candidate corpus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordDiff {
    /// The expected record has no candidate line.
    Missing { id: String },
    /// The candidate has a line the expected corpus does not.
    Extra { id: String },
    /// The same id appears more than once; later copies are ignored.
    Duplicate { id: String },
    /// Both sides have the record but a field differs.
    FieldMismatch {
        id: String,
        field: &'static str,
        expected: Option<String>,
        actual: Option<String>,
    },
}

impl fmt::Display for RecordDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecordDiff::Missing { id } => write!(f, "missing record '{id}'"),
            RecordDiff::Extra { id } => write!(f, "unexpected record '{id}'"),
            RecordDiff::Duplicate { id } => write!(f, "duplicate record '{id}'"),
            RecordDiff::FieldMismatch {
                id,
                field,
                expected,
                actual,
            } => write!(
                f,
                "record '{id}' field '{field}': expected {expected:?}, got {actual:?}"
            ),
        }
    }
}

/// Index records by id, reporting duplicates after the first.
fn by_id(records: &[ParityRecord]) -> (Vec<&ParityRecord>, Vec<String>) {
    let mut seen = std::collections::BTreeSet::new();
    let mut unique = Vec::new();
    let mut duplicates = Vec::new();
    for record in records {
        if seen.insert(record.id.clone()) {
            unique.push(record);
        } else {
            duplicates.push(record.id.clone());
        }
    }
    (unique, duplicates)
}

/// Compare a candidate corpus against the expected one.
///
/// Records are matched by `id`, not by position, so reordering a corpus is
/// not a difference. Every field is compared on its own; `expected_output_hex`
/// and `expected_error` compare as `Option`, so absence and an empty string
/// differ. The result is ordered: expected records in file order, then extras.
pub fn diff(expected: &[ParityRecord], actual: &[ParityRecord]) -> Vec<RecordDiff> {
    let (expected_unique, _) = by_id(expected);
    let (actual_unique, actual_duplicates) = by_id(actual);

    let mut actual_by_id = std::collections::BTreeMap::new();
    for record in &actual_unique {
        actual_by_id.insert(record.id.as_str(), *record);
    }

    let mut diffs = Vec::new();
    for record in &expected_unique {
        match actual_by_id.remove(record.id.as_str()) {
            None => diffs.push(RecordDiff::Missing {
                id: record.id.clone(),
            }),
            Some(candidate) => {
                let mut compare =
                    |field: &'static str, expected: Option<&String>, actual: Option<&String>| {
                        if expected != actual {
                            diffs.push(RecordDiff::FieldMismatch {
                                id: record.id.clone(),
                                field,
                                expected: expected.cloned(),
                                actual: actual.cloned(),
                            });
                        }
                    };
                compare(
                    "subsystem",
                    Some(&record.subsystem),
                    Some(&candidate.subsystem),
                );
                compare("input_hex", Some(&record.input_hex), Some(&candidate.input_hex));
                compare(
                    "expected_output_hex",
                    record.expected_output_hex.as_ref(),
                    candidate.expected_output_hex.as_ref(),
                );
                compare(
                    "expected_error",
                    record.expected_error.as_ref(),
                    candidate.expected_error.as_ref(),
                );
            }
        }
    }
    for record in actual_by_id.values() {
        diffs.push(RecordDiff::Extra {
            id: record.id.clone(),
        });
    }
    for id in actual_duplicates {
        diffs.push(RecordDiff::Duplicate { id });
    }
    diffs
}

/// What running a candidate corpus against the expected one produced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunReport {
    /// Records in the expected corpus.
    pub total: usize,
    /// Records that matched exactly.
    pub passed: usize,
    /// The differences, in [`diff`] order.
    pub diffs: Vec<RecordDiff>,
}

impl RunReport {
    /// Whether every expected record matched and there were no extras.
    pub fn is_success(&self) -> bool {
        self.diffs.is_empty()
    }

    /// A count of the differences by kind: `(missing, extra, duplicate,
    /// mismatched)`.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let mut counts = (0, 0, 0, 0);
        for diff in &self.diffs {
            match diff {
                RecordDiff::Missing { .. } => counts.0 += 1,
                RecordDiff::Extra { .. } => counts.1 += 1,
                RecordDiff::Duplicate { .. } => counts.2 += 1,
                RecordDiff::FieldMismatch { .. } => counts.3 += 1,
            }
        }
        counts
    }

    /// A one-line summary.
    pub fn summary(&self) -> String {
        let (missing, extra, duplicate, mismatched) = self.counts();
        format!(
            "{} records, {} passed, {} failed ({} missing, {} extra, {} duplicate, {} mismatched)",
            self.total,
            self.passed,
            self.total - self.passed + extra + duplicate,
            missing,
            extra,
            duplicate,
            mismatched
        )
    }

    /// The process exit code a runner should return: 0 on success, 1 on a
    /// difference.
    pub fn exit_code(&self) -> i32 {
        if self.is_success() {
            0
        } else {
            1
        }
    }
}

/// Run a candidate corpus against the expected one.
pub fn run(expected: &[ParityRecord], candidate: &[ParityRecord]) -> RunReport {
    let diffs = diff(expected, candidate);
    let mismatched_ids: std::collections::BTreeSet<&str> = diffs
        .iter()
        .map(|diff| match diff {
            RecordDiff::Missing { id }
            | RecordDiff::Extra { id }
            | RecordDiff::Duplicate { id }
            | RecordDiff::FieldMismatch { id, .. } => id.as_str(),
        })
        .collect();
    let passed = expected
        .iter()
        .filter(|record| !mismatched_ids.contains(record.id.as_str()))
        .count();
    RunReport {
        total: expected.len(),
        passed,
        diffs,
    }
}

/// The runner proper: read the expected corpus and the candidate output
/// file, compare them, and return the report.
pub fn run_candidate_file(
    expected_path: &Path,
    candidate_path: &Path,
) -> Result<RunReport, CorpusError> {
    let expected = load(expected_path)?;
    let candidate = load(candidate_path)?;
    Ok(run(&expected, &candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<ParityRecord> {
        vec![
            ParityRecord::with_output("a", "fc.io.raw", "00ff", "abcd"),
            ParityRecord::with_error("b", "chain.transfer", "0102", "insufficient balance"),
            ParityRecord::new("c", "protocol.ops", ""),
        ]
    }

    #[test]
    fn jsonl_round_trips() {
        let records = sample();
        let text = to_jsonl(&records);
        assert_eq!(text.lines().count(), 3);
        assert_eq!(parse_jsonl(&text).unwrap(), records);
    }

    #[test]
    fn a_record_has_the_documented_fields_in_order() {
        let record = ParityRecord::with_output("x", "sub", "00", "ff");
        let json = record.to_json();
        assert_eq!(
            json,
            r#"{"id":"x","subsystem":"sub","input_hex":"00","expected_output_hex":"ff"}"#
        );
        let parsed = ParityRecord::from_json(&json).unwrap();
        assert_eq!(parsed, record);
        assert_eq!(parsed.expected_error, None);
    }

    #[test]
    fn absence_and_empty_expected_error_differ() {
        let absent = ParityRecord::new("x", "sub", "00");
        let empty = ParityRecord {
            expected_error: Some(String::new()),
            ..absent.clone()
        };
        assert_ne!(absent, empty);
        assert_ne!(
            diff(&[absent.clone()], &[empty.clone()]),
            Vec::new()
        );
        assert_eq!(parse_jsonl(&to_jsonl(&[empty])).unwrap()[0].expected_error, Some(String::new()));
    }

    #[test]
    fn comments_and_blank_lines_are_skipped() {
        let text = "# a comment\n\n{\"id\":\"a\",\"subsystem\":\"s\",\"input_hex\":\"00\"}\n";
        let records = parse_jsonl(text).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].id, "a");
    }

    #[test]
    fn malformed_lines_name_their_line() {
        let text = "{\"id\":\"a\",\"subsystem\":\"s\",\"input_hex\":\"00\"}\nnot json\n";
        let error = parse_jsonl(text).unwrap_err().to_string();
        assert!(error.contains("line 2"), "{error}");
    }

    #[test]
    fn a_missing_required_field_is_reported() {
        let error = ParityRecord::from_json(r#"{"id":"a","subsystem":"s"}"#).unwrap_err();
        assert_eq!(error.to_string(), "missing required field 'input_hex'");
        // Unknown members are ignored, and null reads as absent.
        let record = ParityRecord::from_json(
            r#"{"id":"a","subsystem":"s","input_hex":"00","expected_error":null,"zzz":1}"#,
        )
        .unwrap();
        assert_eq!(record.expected_error, None);
    }

    #[test]
    fn validate_checks_hex() {
        assert!(ParityRecord::new("a", "s", "00ff").validate().is_ok());
        assert!(ParityRecord::new("a", "s", "0").validate().is_err());
        assert!(ParityRecord::new("a", "s", "zz").validate().is_err());
        assert!(ParityRecord::new("", "s", "").validate().is_err());
        assert!(ParityRecord::new("a", "", "").validate().is_err());
        let mut record = ParityRecord::new("a", "s", "");
        record.expected_output_hex = Some("abc".to_string());
        assert!(record.validate().is_err());
    }

    #[test]
    fn diff_matches_by_id_not_position() {
        let expected = sample();
        let mut candidate = sample();
        candidate.reverse();
        assert!(diff(&expected, &candidate).is_empty());
    }

    #[test]
    fn diff_reports_each_kind() {
        let expected = sample();
        let candidate = vec![
            ParityRecord::with_output("a", "fc.io.raw", "00ff", "abce"), // mismatch
            ParityRecord::new("d", "other", ""),                          // extra
            // b is missing
        ];
        let diffs = diff(&expected, &candidate);
        assert_eq!(
            diffs,
            vec![
                RecordDiff::FieldMismatch {
                    id: "a".to_string(),
                    field: "expected_output_hex",
                    expected: Some("abcd".to_string()),
                    actual: Some("abce".to_string()),
                },
                RecordDiff::Missing {
                    id: "b".to_string()
                },
                RecordDiff::Missing {
                    id: "c".to_string()
                },
                RecordDiff::Extra {
                    id: "d".to_string()
                },
            ]
        );
    }

    #[test]
    fn duplicates_are_reported() {
        let expected = vec![ParityRecord::new("a", "s", "")];
        let actual = vec![
            ParityRecord::new("a", "s", ""),
            ParityRecord::new("a", "s", ""),
        ];
        assert_eq!(
            diff(&expected, &actual),
            vec![RecordDiff::Duplicate {
                id: "a".to_string()
            }]
        );
    }

    #[test]
    fn run_counts_passes() {
        let expected = sample();
        let mut candidate = sample();
        candidate[0].expected_output_hex = Some("0000".to_string());
        let report = run(&expected, &candidate);
        assert_eq!(report.total, 3);
        assert_eq!(report.passed, 2);
        assert!(!report.is_success());
        assert_eq!(report.exit_code(), 1);
        assert_eq!(report.counts(), (0, 0, 0, 1));
        assert!(report.summary().contains("2 passed"), "{}", report.summary());

        let report = run(&expected, &expected);
        assert!(report.is_success());
        assert_eq!(report.passed, 3);
        assert_eq!(report.exit_code(), 0);
    }

    #[test]
    fn load_and_save_use_the_file_system() {
        let dir = crate::util::scratch_dir("corpus");
        let expected_path = dir.join("expected.jsonl");
        let candidate_path = dir.join("candidate.jsonl");
        save(&expected_path, &sample()).unwrap();
        save(&candidate_path, &sample()).unwrap();
        assert_eq!(load(&expected_path).unwrap(), sample());
        let report = run_candidate_file(&expected_path, &candidate_path).unwrap();
        assert!(report.is_success());
        assert_eq!(report.passed, 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
