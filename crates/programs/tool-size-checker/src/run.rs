//! The C++ `main`: the captured streams and the JSON listing.
//!
//! [`run`] performs the same steps in the same order as `main`: the witness
//! simulation, the per-operation JSON array on standard output, the
//! `block_header` line, then the `signed_block` dumps. It returns a
//! [`RunOutput`] instead of writing to the process streams so that tests can
//! inspect it; a real `main` would print the two fields.

use fc_base::variant::Variant;
use fc_base::variant_object::MutableVariantObject;
use protocol::core::block::{BlockHeader, SignedBlock};

use crate::operation_sizes::{operation_sizes, sort_by_mem_size, OpSize};
use crate::witness::{format_witnesses, simulate};

/// What a `main` would have written: exit code and the two streams.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunOutput {
    /// The value `main` returns.
    pub exit_code: i32,
    /// Everything written to `std::cout`.
    pub stdout: String,
    /// Everything written to `std::cerr`.
    pub stderr: String,
}

impl RunOutput {
    /// Append text to the captured standard output.
    pub fn print_stdout(&mut self, text: impl AsRef<str>) {
        self.stdout.push_str(text.as_ref());
    }

    /// Append text to the captured standard error.
    pub fn print_stderr(&mut self, text: impl AsRef<str>) {
        self.stderr.push_str(text.as_ref());
    }
}

/// One `g_op_types` entry as the C++ `fc::json::to_string` renders it.
///
/// The C++ `mutable_variant_object` gets `name`, `mem_size` and `wire_size`
/// in that order, and `fc::json` keeps insertion order.
pub fn entry_to_json(entry: &OpSize) -> String {
    let mut object = MutableVariantObject::new();
    object.push("name", Variant::String(entry.name.clone()));
    object.push("mem_size", Variant::Uint64(entry.mem_size as u64));
    object.push("wire_size", Variant::Uint64(entry.wire_size));
    match fc_io::json::to_string(&object.as_variant()) {
        Ok(text) => text,
        Err(error) => format!("{{\"error\":\"{error}\"}}"),
    }
}

/// The JSON array that the C++ program prints, including the surrounding
/// `[\n` / `]\n` and the `,\n` separators.
pub fn render_operation_array(entries: &[OpSize]) -> String {
    let mut out = String::from("[\n");
    for (index, entry) in entries.iter().enumerate() {
        out.push_str("   ");
        out.push_str(&entry_to_json(entry));
        if index < entries.len() - 1 {
            out.push_str(",\n");
        } else {
            out.push('\n');
        }
    }
    out.push_str("]\n");
    out
}

/// `sizeof(block_header)` and `fc::raw::pack_size(block_header())`.
pub fn block_header_sizes() -> (usize, usize) {
    let header = BlockHeader::default();
    let packed = fc_io::raw::pack_size(&header).unwrap_or(0);
    (std::mem::size_of::<BlockHeader>(), packed)
}

/// `sizeof(signed_block)` and `fc::raw::pack_size(signed_block())`.
pub fn signed_block_sizes() -> (usize, usize) {
    let block = SignedBlock::default();
    let packed = fc_io::raw::pack_size(&block).unwrap_or(0);
    (std::mem::size_of::<SignedBlock>(), packed)
}

/// The port of `main`.
pub fn run() -> RunOutput {
    let mut output = RunOutput::default();

    let stats = simulate();
    output.print_stderr(format!(
        "witnesses.back() - witnesses.front(): {}\n",
        stats.spread
    ));
    output.print_stderr(format!("60*60*24*30/50: {}\n", stats.expected));
    output.print_stderr(format!("deviation: {}\n", stats.deviation));
    output.print_stderr(format!(
        "witnesses: {}\n",
        format_witnesses(&stats.witnesses)
    ));

    match operation_sizes() {
        Ok(mut entries) => {
            sort_by_mem_size(&mut entries);
            output.print_stdout(render_operation_array(&entries));
        }
        Err(error) => {
            // The C++ catches the fc exception and dumps it, then returns 0.
            output.print_stderr(format!("packing an operation failed: {error}\n"));
        }
    }

    let (header_mem, header_wire) = block_header_sizes();
    output.print_stderr(format!(
        "Size of block header: {header_mem} {header_wire}\n"
    ));

    let (block_mem, block_wire) = signed_block_sizes();
    output.print_stderr(format!("sizeof(signed_block): {block_mem}\n"));
    output.print_stderr(format!(
        "fc::raw::pack_size(signed_block()): {block_wire}\n"
    ));

    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation_sizes::operation_sizes;

    #[test]
    fn the_array_has_one_line_per_operation() {
        let mut entries = operation_sizes().expect("packs");
        sort_by_mem_size(&mut entries);
        let text = render_operation_array(&entries);
        assert!(text.starts_with("[\n"));
        assert!(text.ends_with("]\n"));
        let lines: Vec<&str> = text.lines().collect();
        // opening bracket, one line per entry, closing bracket
        assert_eq!(lines.len(), entries.len() + 2);
        for line in &lines[1..lines.len() - 1] {
            assert!(line.starts_with("   {\"name\":\"graphene::protocol::"));
        }
        // The last entry has no trailing comma.
        assert!(!lines[lines.len() - 2].ends_with(','));
        assert!(lines[1].ends_with(','));
    }

    #[test]
    fn entries_are_sorted_by_memory_size_in_the_output() {
        let sizes = operation_sizes().expect("packs");
        let mut sorted = sizes.clone();
        sort_by_mem_size(&mut sorted);
        let text = render_operation_array(&sorted);
        let mut previous = usize::MAX;
        for line in text.lines().skip(1).take(sorted.len()) {
            let mem_start = line.find("\"mem_size\":").unwrap() + "\"mem_size\":".len();
            let rest = &line[mem_start..];
            let end = rest.find(',').unwrap();
            let mem: usize = rest[..end].parse().unwrap();
            assert!(mem <= previous);
            previous = mem;
        }
    }

    #[test]
    fn the_entry_json_keeps_the_cpp_field_order() {
        let entry = OpSize {
            tag: 0,
            name: "graphene::protocol::transfer_operation".to_string(),
            mem_size: 120,
            wire_size: 23,
        };
        assert_eq!(
            entry_to_json(&entry),
            "{\"name\":\"graphene::protocol::transfer_operation\",\"mem_size\":120,\"wire_size\":23}"
        );
    }

    #[test]
    fn run_fills_both_streams_and_exits_zero() {
        let output = run();
        assert_eq!(output.exit_code, 0);
        assert!(output.stdout.contains("transfer_operation"));
        assert!(output.stderr.contains("Size of block header: "));
        assert!(output.stderr.contains("sizeof(signed_block): "));
        assert!(output.stderr.contains("fc::raw::pack_size(signed_block()): "));
        assert!(output.stderr.contains("witnesses: ["));
    }

    #[test]
    fn header_and_block_sizes_are_nonzero() {
        let (header_mem, header_wire) = block_header_sizes();
        assert!(header_mem > 0);
        assert!(header_wire > 0);
        let (block_mem, block_wire) = signed_block_sizes();
        assert!(block_mem >= header_mem);
        assert!(block_wire > header_wire);
    }
}
