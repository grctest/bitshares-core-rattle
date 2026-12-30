//! The C++ `main`: the `ChainTypes.operations` block and the generator run.
//!
//! ```text
//! std::cout << "ChainTypes.operations=\n";
//! for (size_t i = 0; i < op.count(); ++i) {
//!    op.set_which(i);
//!    op.visit(serialize_type_visitor(i));
//! }
//! std::cout << "\n";
//! ... name the static variants ...
//! ... init the serializer roots ...
//! for (const auto& gen : serializers) gen();
//! ```
//!
//! [`render_operation_list`] is the first block (one `    NAME: TAG` line per
//! alternative, where `NAME` went through `remove_namespace`), and [`run`]
//! performs the naming, the initialization and the generation.

use crate::catalog::{init_roots, operation_cpp_names};
use crate::js_name::remove_namespace;
use crate::registry::Registry;

/// What a `main` would have written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The value `main` returns (always 0).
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

/// The `ChainTypes.operations=` block, including its trailing blank line.
pub fn render_operation_list() -> String {
    let mut out = String::from("ChainTypes.operations=\n");
    for (tag, name) in operation_cpp_names().iter().enumerate() {
        out.push_str(&format!("    {}: {}\n", remove_namespace(name), tag));
    }
    out.push('\n');
    out
}

/// The whole program's output.
pub fn run() -> RunOutput {
    let mut output = RunOutput::default();
    output.print_stdout(render_operation_list());

    let mut registry = Registry::new();
    init_roots(&mut registry);
    output.print_stdout(registry.generate());

    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::operations::Operation;

    #[test]
    fn the_operation_list_is_the_cpp_format() {
        let text = render_operation_list();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "ChainTypes.operations=");
        assert_eq!(lines[1], "    graphene_protocol::transfer: 0");
        assert_eq!(
            lines[Operation::count()],
            "    graphene_protocol::limit_order_update: 77"
        );
        // One header, 78 entries and one empty line.
        assert_eq!(lines.len(), Operation::count() + 2);
        assert_eq!(lines[Operation::count() + 1], "");
    }

    #[test]
    fn the_operation_names_have_one_namespace_replaced() {
        // remove_namespace only replaces the first "::".
        assert!(render_operation_list().contains("graphene_protocol::account_create: 5"));
    }

    #[test]
    fn the_output_starts_with_the_list_and_the_fee_variant() {
        let output = run();
        assert_eq!(output.exit_code, 0);
        assert!(output.stderr.is_empty());
        assert!(output
            .stdout
            .starts_with("ChainTypes.operations=\n"));
        assert!(output.stdout.contains(
            "var fee_parameters = static_variant([\n    graphene_protocol::transfer_operation::fee_params,"
        ));
        assert!(output.stdout.contains("var operation = static_variant(["));
    }

    #[test]
    fn the_operation_variant_and_the_registered_operation_blocks() {
        let output = run();
        // The static variant lists transfer first.
        let operation_start = output.stdout.find("var operation = static_variant([").unwrap();
        let after = &output.stdout[operation_start..];
        assert!(after.starts_with(
            "var operation = static_variant([\n    graphene_protocol::transfer"
        ));
        // Its serializer block exists, with the C++ member order.
        assert!(output.stdout.contains(
            "export const graphene_protocol_transfer = new Serializer(\"graphene_protocol_transfer\", {\n"
        ));
        let block_start = output
            .stdout
            .find("export const graphene_protocol_transfer = new Serializer")
            .unwrap();
        let block = &output.stdout[block_start..];
        let block = &block[..block.find("});").unwrap()];
        let fee = block.find("    fee: ").unwrap();
        let from = block.find("    from: ").unwrap();
        let to = block.find("    to: ").unwrap();
        let amount = block.find("    amount: ").unwrap();
        let memo = block.find("    memo: ").unwrap();
        let extensions = block.find("    extensions: ").unwrap();
        assert!(fee < from && from < to && to < amount && amount < memo && memo < extensions);
        assert!(block.contains("memo: optional(graphene_protocol::memo_data)"));
        assert!(block.contains("extensions: set(future_extensions)"));
    }

    #[test]
    fn the_asset_block_has_the_object_id_and_share_type_names() {
        let output = run();
        assert!(output.stdout.contains(
            "export const graphene_protocol_asset = new Serializer(\"graphene_protocol_asset\", {\n    amount: int64,\n    asset_id: protocol_id_type(\"asset\"),\n});\n\n"
        ));
    }

    #[test]
    fn the_registration_order_follows_the_cpp_depth_first_init() {
        let output = run();
        let positions = [
            "var fee_parameters",
            "export const graphene_protocol_fee_schedule",
            "var future_extensions",
            "var operation",
            "export const graphene_protocol_processed_transaction",
            "export const graphene_protocol_signed_block",
            "export const graphene_protocol_block_header",
            "export const graphene_protocol_signed_block_header",
            "export const graphene_protocol_transaction",
            "export const graphene_protocol_signed_transaction",
            "export const graphene_custom_operations_account_storage_map",
        ]
        .map(|needle| {
            output
                .stdout
                .find(needle)
                .unwrap_or_else(|| panic!("missing {needle}"))
        });
        for pair in positions.windows(2) {
            assert!(pair[0] < pair[1]);
        }
    }

    #[test]
    fn the_fee_variant_precedes_the_operation_variant() {
        let output = run();
        let fees = output.stdout.find("var fee_parameters").unwrap();
        let operations = output.stdout.find("var operation =").unwrap();
        assert!(fees < operations);
        // All fee alternatives are listed.
        let fees_text = &output.stdout[fees..operations];
        assert_eq!(fees_text.matches("fee_params").count(), Operation::count());
    }
}
