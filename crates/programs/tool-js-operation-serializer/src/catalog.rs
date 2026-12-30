//! The explicit replacement for the C++ `FC_REFLECT` metadata.
//!
//! C++ gets member names, member types and static-variant alternatives from
//! compile-time reflection. Rattle has none, so this module keeps the same
//! information as data ([`Catalog`]) and the `main` initialization list as
//! [`init_roots`].
//!
//! ## The operation list
//!
//! The 78 operation alternatives are derived from the ported
//! [`Operation`](protocol::core::operations::Operation) enum:
//! `variant_name()` is the Rust name, `snake_case(..) + "_operation"` is the
//! C++ type's short name, and `graphene::protocol::` is its namespace. A test
//! checks the result against the enum's tag order.
//!
//! ## What is registered
//!
//! | C++ root | Here |
//! |---|---|
//! | `fee_parameters` static variant | registered, all 78 fee-parameter alternatives |
//! | `operation` static variant | registered, all 78 operation alternatives |
//! | `future_extensions` static variant | registered with its `void_t` alternative when a member references it |
//! | `operation_result` | name assigned; the alternatives are not cataloged, so it is not emitted |
//! | `worker_initializer`, `predicate`, `vesting_policy_initializer` | names assigned; no alternatives |
//! | `fee_schedule`, `signed_block`, `block_header`, `signed_block_header`, `transaction`, `signed_transaction`, `account_storage_map` | registered |
//!
//! The reflected-type catalog covers the value types `asset`, `price`,
//! `authority`, `memo_data`, `public_key_type`, `void_t`, `block_header`,
//! `signed_block_header`, `signed_block`, `transaction`,
//! `signed_transaction`, `processed_transaction` and `fee_schedule`, and the
//! operations `transfer`, `limit_order_cancel`, `account_transfer` and
//! `asset_reserve`.
//! Every other operation is still an alternative of the `operation` static
//! variant, but has no `Serializer` block. Adding a type is one
//! [`Catalog::insert`] call with the C++ `FC_REFLECT` member order; the
//! remaining work is transcribing the rest of the headers.
//!
//! ## Why it is not complete
//!
//! The full graph has hundreds of types, and member *types* are not in the
//! `FC_REFLECT` macros (only member names), so each entry has to be read from
//! the C++ struct declarations. The machinery ([`crate::registry`]) is
//! complete and the output for every registered type matches the C++ format.

use std::collections::BTreeMap;

use protocol::core::operations::Operation;

use crate::js_name::JsName;
use crate::registry::Registry;

/// The C++ `graphene::protocol` namespace prefix.
pub const PROTOCOL_NAMESPACE: &str = "graphene::protocol";

/// The reflected-type metadata: C++ type name to members.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    types: BTreeMap<String, Vec<(String, JsName)>>,
}

impl Catalog {
    /// An empty catalog.
    pub fn new() -> Self {
        Catalog::default()
    }

    /// Register one reflected type.
    pub fn insert(&mut self, cpp_name: &str, members: Vec<(String, JsName)>) {
        self.types.insert(cpp_name.to_string(), members);
    }

    /// The members of a type, in `FC_REFLECT` order.
    pub fn members(&self, cpp_name: &str) -> Option<&Vec<(String, JsName)>> {
        self.types.get(cpp_name)
    }

    /// How many types are registered.
    pub fn len(&self) -> usize {
        self.types.len()
    }

    /// Is the catalog empty?
    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }
}

/// `Transfer` to `transfer`: the C++ type names are the Rust variant names in
/// snake case.
pub fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (index, character) in name.chars().enumerate() {
        if character.is_ascii_uppercase() {
            if index != 0 {
                out.push('_');
            }
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(character);
        }
    }
    out
}

/// The C++ operation type names, in tag order:
/// `graphene::protocol::transfer_operation`, ...
pub fn operation_cpp_names() -> Vec<String> {
    Operation::all_variants()
        .iter()
        .map(|op| {
            format!(
                "{PROTOCOL_NAMESPACE}::{}_operation",
                snake_case(op.variant_name())
            )
        })
        .collect()
}

/// The C++ fee-parameter type names, in tag order:
/// `graphene::protocol::transfer_operation::fee_params_t`, ...
pub fn fee_parameter_cpp_names() -> Vec<String> {
    operation_cpp_names()
        .iter()
        .map(|name| format!("{name}::fee_params_t"))
        .collect()
}

/// The `operation` static variant's alternatives.
pub fn operation_alternatives() -> Vec<JsName> {
    operation_cpp_names()
        .iter()
        .map(|name| JsName::Raw(name.clone()))
        .collect()
}

/// The `fee_parameters` static variant's alternatives.
pub fn fee_parameter_alternatives() -> Vec<JsName> {
    fee_parameter_cpp_names()
        .iter()
        .map(|name| JsName::Raw(name.clone()))
        .collect()
}

fn future_extensions() -> JsName {
    JsName::StaticVariant {
        cpp_name: format!("{PROTOCOL_NAMESPACE}::future_extensions"),
        // `future_extensions = static_variant<void_t>`.
        alternatives: vec![JsName::raw("graphene::protocol::void_t")],
    }
}

fn extensions() -> JsName {
    JsName::FlatSet(Box::new(future_extensions()))
}

fn asset() -> JsName {
    JsName::raw("graphene::protocol::asset")
}

fn account() -> JsName {
    JsName::ProtocolId("account".to_string())
}

fn public_key() -> JsName {
    JsName::raw("graphene::protocol::public_key_type")
}

/// The metadata transcribed so far.
pub fn catalog() -> Catalog {
    let mut catalog = Catalog::new();

    catalog.insert(
        "graphene::protocol::asset",
        vec![
            ("amount".to_string(), JsName::raw("int64_t")),
            ("asset_id".to_string(), JsName::ProtocolId("asset".to_string())),
        ],
    );
    catalog.insert(
        "graphene::protocol::price",
        vec![
            ("base".to_string(), asset()),
            ("quote".to_string(), asset()),
        ],
    );
    catalog.insert(
        "graphene::protocol::public_key_type",
        vec![(
            "key_data".to_string(),
            JsName::raw("fc::ecc::public_key_data"),
        )],
    );
    catalog.insert(
        "graphene::protocol::memo_data",
        vec![
            ("from".to_string(), public_key()),
            ("to".to_string(), public_key()),
            ("nonce".to_string(), JsName::raw("uint64_t")),
            ("message".to_string(), JsName::raw("std::vector<char>")),
        ],
    );
    catalog.insert("graphene::protocol::void_t", Vec::new());
    catalog.insert(
        "graphene::protocol::authority",
        vec![
            ("weight_threshold".to_string(), JsName::raw("uint32_t")),
            (
                "account_auths".to_string(),
                JsName::Map(Box::new(account()), Box::new(JsName::raw("uint16_t"))),
            ),
            (
                "key_auths".to_string(),
                JsName::Map(
                    Box::new(public_key()),
                    Box::new(JsName::raw("uint16_t")),
                ),
            ),
            (
                "address_auths".to_string(),
                JsName::Map(
                    Box::new(JsName::raw("graphene::protocol::address")),
                    Box::new(JsName::raw("uint16_t")),
                ),
            ),
        ],
    );

    catalog.insert(
        "graphene::protocol::block_header",
        vec![
            ("previous".to_string(), JsName::raw("fc::ripemd160")),
            ("timestamp".to_string(), JsName::TimePointSec),
            ("witness".to_string(), JsName::ProtocolId("witness".to_string())),
            (
                "transaction_merkle_root".to_string(),
                JsName::raw("fc::ripemd160"),
            ),
            ("extensions".to_string(), extensions()),
        ],
    );
    catalog.insert(
        "graphene::protocol::signed_block_header",
        vec![
            // The base's members are inherited first.
            ("previous".to_string(), JsName::raw("fc::ripemd160")),
            ("timestamp".to_string(), JsName::TimePointSec),
            ("witness".to_string(), JsName::ProtocolId("witness".to_string())),
            (
                "transaction_merkle_root".to_string(),
                JsName::raw("fc::ripemd160"),
            ),
            ("extensions".to_string(), extensions()),
            (
                "witness_signature".to_string(),
                JsName::raw("fc::ecc::compact_signature"),
            ),
        ],
    );
    catalog.insert(
        "graphene::protocol::signed_block",
        vec![
            ("previous".to_string(), JsName::raw("fc::ripemd160")),
            ("timestamp".to_string(), JsName::TimePointSec),
            ("witness".to_string(), JsName::ProtocolId("witness".to_string())),
            (
                "transaction_merkle_root".to_string(),
                JsName::raw("fc::ripemd160"),
            ),
            ("extensions".to_string(), extensions()),
            (
                "witness_signature".to_string(),
                JsName::raw("fc::ecc::compact_signature"),
            ),
            (
                "transactions".to_string(),
                JsName::Array(Box::new(JsName::raw(
                    "graphene::protocol::processed_transaction",
                ))),
            ),
        ],
    );
    catalog.insert(
        "graphene::protocol::transaction",
        vec![
            ("ref_block_num".to_string(), JsName::raw("uint16_t")),
            ("ref_block_prefix".to_string(), JsName::raw("uint32_t")),
            ("expiration".to_string(), JsName::TimePointSec),
            (
                "operations".to_string(),
                JsName::Array(Box::new(JsName::StaticVariant {
                    cpp_name: format!("{PROTOCOL_NAMESPACE}::operation"),
                    alternatives: operation_alternatives(),
                })),
            ),
            ("extensions".to_string(), extensions()),
        ],
    );
    catalog.insert(
        "graphene::protocol::signed_transaction",
        vec![
            ("ref_block_num".to_string(), JsName::raw("uint16_t")),
            ("ref_block_prefix".to_string(), JsName::raw("uint32_t")),
            ("expiration".to_string(), JsName::TimePointSec),
            (
                "operations".to_string(),
                JsName::Array(Box::new(JsName::StaticVariant {
                    cpp_name: format!("{PROTOCOL_NAMESPACE}::operation"),
                    alternatives: operation_alternatives(),
                })),
            ),
            ("extensions".to_string(), extensions()),
            (
                "signatures".to_string(),
                JsName::Array(Box::new(JsName::raw("fc::ecc::compact_signature"))),
            ),
        ],
    );
    catalog.insert(
        "graphene::protocol::processed_transaction",
        vec![
            // precomputable_transaction inherits signed_transaction, whose
            // members are flattened into this list; then operation_results.
            ("ref_block_num".to_string(), JsName::raw("uint16_t")),
            ("ref_block_prefix".to_string(), JsName::raw("uint32_t")),
            ("expiration".to_string(), JsName::TimePointSec),
            (
                "operations".to_string(),
                JsName::Array(Box::new(JsName::StaticVariant {
                    cpp_name: format!("{PROTOCOL_NAMESPACE}::operation"),
                    alternatives: operation_alternatives(),
                })),
            ),
            ("extensions".to_string(), extensions()),
            (
                "signatures".to_string(),
                JsName::Array(Box::new(JsName::raw("fc::ecc::compact_signature"))),
            ),
            (
                "operation_results".to_string(),
                JsName::Array(Box::new(JsName::StaticVariant {
                    cpp_name: format!("{PROTOCOL_NAMESPACE}::operation_result"),
                    alternatives: Vec::new(),
                })),
            ),
        ],
    );

    catalog.insert(
        "graphene::protocol::fee_schedule",
        vec![
            (
                "parameters".to_string(),
                JsName::FlatSet(Box::new(JsName::StaticVariant {
                    cpp_name: format!("{PROTOCOL_NAMESPACE}::fee_parameters"),
                    alternatives: fee_parameter_alternatives(),
                })),
            ),
            ("scale".to_string(), JsName::raw("uint32_t")),
        ],
    );
    catalog.insert(
        "graphene::custom_operations::account_storage_map",
        vec![
            ("remove".to_string(), JsName::raw("bool")),
            ("catalog".to_string(), JsName::raw("string")),
            (
                "key_values".to_string(),
                JsName::Map(
                    Box::new(JsName::raw("string")),
                    Box::new(JsName::Optional(Box::new(JsName::raw("string")))),
                ),
            ),
        ],
    );

    catalog.insert(
        "graphene::protocol::transfer_operation",
        vec![
            ("fee".to_string(), asset()),
            ("from".to_string(), account()),
            ("to".to_string(), account()),
            ("amount".to_string(), asset()),
            (
                "memo".to_string(),
                JsName::Optional(Box::new(JsName::raw("graphene::protocol::memo_data"))),
            ),
            ("extensions".to_string(), extensions()),
        ],
    );
    catalog.insert(
        "graphene::protocol::limit_order_cancel_operation",
        vec![
            ("fee".to_string(), asset()),
            ("fee_paying_account".to_string(), account()),
            (
                "order".to_string(),
                JsName::ProtocolId("limit_order".to_string()),
            ),
            ("extensions".to_string(), extensions()),
        ],
    );
    catalog.insert(
        "graphene::protocol::account_transfer_operation",
        vec![
            ("fee".to_string(), asset()),
            ("account_id".to_string(), account()),
            ("new_owner".to_string(), account()),
            ("extensions".to_string(), extensions()),
        ],
    );
    catalog.insert(
        "graphene::protocol::asset_reserve_operation",
        vec![
            ("fee".to_string(), asset()),
            ("payer".to_string(), account()),
            ("amount".to_string(), asset()),
            ("extensions".to_string(), extensions()),
        ],
    );

    catalog
}

/// The `main` initialization list, as far as the catalog reaches.
///
/// The seven `js_name<..>::name("..")` assignments come first, in the C++
/// order, then the `serializer<..>::init()` roots. Roots with no metadata are
/// documented in the module docs and skipped.
pub fn init_roots(registry: &mut Registry) {
    registry.assign_static_variant_name("graphene::protocol::fee_parameters", "fee_parameters");
    registry.assign_static_variant_name("graphene::protocol::operation", "operation");
    registry.assign_static_variant_name("graphene::protocol::operation_result", "operation_result");
    registry.assign_static_variant_name("graphene::protocol::future_extensions", "future_extensions");
    registry.assign_static_variant_name("graphene::protocol::worker_initializer", "worker_initializer");
    registry.assign_static_variant_name("graphene::protocol::predicate", "predicate");
    registry.assign_static_variant_name(
        "graphene::protocol::vesting_policy_initializer",
        "vesting_policy_initializer",
    );

    let catalog = catalog();
    registry.init_static_variant(
        &catalog,
        "graphene::protocol::fee_parameters",
        &fee_parameter_alternatives(),
    );
    registry.init_type(&catalog, "graphene::protocol::fee_schedule");
    registry.init_type(&catalog, "graphene::protocol::signed_block");
    registry.init_type(&catalog, "graphene::protocol::block_header");
    registry.init_type(&catalog, "graphene::protocol::signed_block_header");
    registry.init_static_variant(
        &catalog,
        "graphene::protocol::operation",
        &operation_alternatives(),
    );
    registry.init_type(&catalog, "graphene::protocol::transaction");
    registry.init_type(&catalog, "graphene::protocol::signed_transaction");
    registry.init_type(&catalog, "graphene::custom_operations::account_storage_map");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snake_case_splits_capitalized_words() {
        assert_eq!(snake_case("Transfer"), "transfer");
        assert_eq!(snake_case("LimitOrderCreate"), "limit_order_create");
        assert_eq!(snake_case("FbaDistribute"), "fba_distribute");
        assert_eq!(snake_case("HtlcRedeemed"), "htlc_redeemed");
    }

    #[test]
    fn there_are_78_operations_in_tag_order() {
        let names = operation_cpp_names();
        assert_eq!(names.len(), Operation::count());
        assert_eq!(names[0], "graphene::protocol::transfer_operation");
        assert_eq!(names[77], "graphene::protocol::limit_order_update_operation");
        for (index, name) in names.iter().enumerate() {
            let op = &Operation::all_variants()[index];
            assert!(name.ends_with(&format!("{}_operation", snake_case(op.variant_name()))));
        }
    }

    #[test]
    fn fee_parameters_follow_the_operations() {
        let operations = operation_cpp_names();
        let fees = fee_parameter_cpp_names();
        assert_eq!(operations.len(), fees.len());
        for (operation, fee) in operations.iter().zip(fees.iter()) {
            assert_eq!(*fee, format!("{operation}::fee_params_t"));
        }
    }

    #[test]
    fn the_catalog_has_the_transcribed_types() {
        let catalog = catalog();
        assert_eq!(catalog.len(), 18);
        assert!(catalog.members("graphene::protocol::transfer_operation").is_some());
        assert!(catalog.members("graphene::protocol::nonexistent").is_none());
    }
}
