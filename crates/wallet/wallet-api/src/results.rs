//! Result formatters for the CLI.
//!
//! Ports `wallet_results.cpp`: the CLI prints some results in a readable form
//! instead of raw JSON. The C++ registers `std::function`s in a map; this
//! port is one function, [`format_result`], because the command name is
//! already known at the call site and closures over the wallet do not need to
//! be stored.

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use protocol::asset::asset::Asset;
use protocol::core::operations::Operation;

use crate::error::WalletResult;
use crate::objects::{JsonObject, OperationHistoryObject, MAX_DEPTH};
use crate::operation_printer::{OperationContext, OperationPrinter};

/// `operation_detail`: a history entry with its memo and description.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OperationDetail {
    /// The decrypted memo, if any.
    pub memo: String,
    /// The printed operation.
    pub description: String,
    /// The history object.
    pub op: OperationHistoryObject,
}

impl ToVariant for OperationDetail {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("memo", Variant::string(self.memo.clone()));
        object.set("description", Variant::string(self.description.clone()));
        object.set("op", self.op.to_variant(max_depth)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for OperationDetail {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        Ok(OperationDetail {
            memo: object.index("memo")?.as_string()?,
            description: object.index("description")?.as_string()?,
            op: OperationHistoryObject::from_variant(object.index("op")?).map_err(|_| {
                VariantError::BadCast {
                    from: fc_base::variant::VariantType::Object,
                    to: "operation_history_object",
                }
            })?,
        })
    }
}

/// `operation_detail_ex`: a history entry with its transaction id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OperationDetailEx {
    /// The decrypted memo, if any.
    pub memo: String,
    /// The printed operation.
    pub description: String,
    /// The history object.
    pub op: OperationHistoryObject,
    /// The transaction that carried the operation.
    pub transaction_id: String,
}

impl ToVariant for OperationDetailEx {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("memo", Variant::string(self.memo.clone()));
        object.set("description", Variant::string(self.description.clone()));
        object.set("op", self.op.to_variant(max_depth)?);
        object.set("transaction_id", Variant::string(self.transaction_id.clone()));
        Ok(object.as_variant())
    }
}

impl FromVariant for OperationDetailEx {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        Ok(OperationDetailEx {
            memo: object.index("memo")?.as_string()?,
            description: object.index("description")?.as_string()?,
            op: OperationHistoryObject::from_variant(object.index("op")?).map_err(|_| {
                VariantError::BadCast {
                    from: fc_base::variant::VariantType::Object,
                    to: "operation_history_object",
                }
            })?,
            transaction_id: object.index("transaction_id")?.as_string()?,
        })
    }
}

/// `account_history_operation_detail`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountHistoryOperationDetail {
    /// Operations on the account.
    pub total_count: u32,
    /// Operations returned.
    pub result_count: u32,
    /// The details.
    pub details: Vec<OperationDetailEx>,
}

impl ToVariant for AccountHistoryOperationDetail {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("total_count", Variant::uint64(self.total_count as u64));
        object.set("result_count", Variant::uint64(self.result_count as u64));
        object.set(
            "details",
            Variant::array(
                self.details
                    .iter()
                    .map(|detail| detail.to_variant(max_depth))
                    .collect::<Result<_, _>>()?,
            ),
        );
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountHistoryOperationDetail {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let count = |field: &str| -> Result<u32, VariantError> {
            Ok(object.index(field)?.as_uint64()? as u32)
        };
        let details = object
            .index("details")?
            .get_array()?
            .iter()
            .map(|entry| OperationDetailEx::from_variant(entry, max_depth))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(AccountHistoryOperationDetail {
            total_count: count("total_count")?,
            result_count: count("result_count")?,
            details,
        })
    }
}

/// The operation of a history object, from its `op` JSON.
pub fn history_operation(history: &OperationHistoryObject) -> Option<Operation> {
    let op = history.op().ok()?;
    Operation::from_variant(op, MAX_DEPTH).ok()
}

/// `format_result`: the formatted text for a command, or `None` when the
/// result should be printed as JSON.
pub fn format_result(
    command: &str,
    result: &Variant,
    context: &dyn OperationContext,
) -> WalletResult<Option<String>> {
    match command {
        "help" | "gethelp" => Ok(Some(result.as_string()?)),
        "get_account_history" | "get_relative_account_history" => {
            let details: Vec<OperationDetail> = Vec::<OperationDetail>::from_variant(result, MAX_DEPTH)
                .map_err(|error| crate::error::WalletError::Json(error.message()))?;
            let mut text = String::new();
            for detail in details {
                text.push_str(&format!(
                    "{} {} {} ",
                    detail.op.block_num()?,
                    detail.op.block_time()?,
                    detail.op.id()?
                ));
                if let Some(op) = history_operation(&detail.op) {
                    let printer = OperationPrinter {
                        context,
                        result: None,
                        block_num: detail.op.block_num()?,
                        last_irreversible_block_num: 0,
                    };
                    text.push_str(&printer.print(&op).description);
                }
                text.push_str(" \n");
            }
            Ok(Some(text))
        }
        "get_account_history_by_operations" => {
            let details = AccountHistoryOperationDetail::from_variant(result, MAX_DEPTH)
                .map_err(|error| crate::error::WalletError::Json(error.message()))?;
            let mut text = String::new();
            text.push_str(&format!("total_count : {} \n", details.total_count));
            text.push_str(&format!("result_count : {} \n", details.result_count));
            for detail in details.details {
                text.push_str(&format!(
                    "{} {} {} ",
                    detail.op.block_num()?,
                    detail.op.block_time()?,
                    detail.op.id()?
                ));
                if let Some(op) = history_operation(&detail.op) {
                    let printer = OperationPrinter {
                        context,
                        result: None,
                        block_num: detail.op.block_num()?,
                        last_irreversible_block_num: 0,
                    };
                    text.push_str(&printer.print(&op).description);
                }
                text.push_str(&format!(" transaction_id : {} \n", detail.transaction_id));
            }
            Ok(Some(text))
        }
        "list_account_balances" | "get_blind_balances" => {
            let balances: Vec<Asset> = Vec::<Asset>::from_variant(result, MAX_DEPTH)
                .map_err(|error| crate::error::WalletError::Json(error.message()))?;
            let mut text = String::new();
            for balance in balances {
                text.push_str(&context.format_asset(&balance));
                text.push('\n');
            }
            Ok(Some(text))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation_printer::OperationContext;
    use protocol::types::ids::{AccountId, AssetId};

    struct TestContext;

    impl OperationContext for TestContext {
        fn account_name(&self, id: &AccountId) -> String {
            id.to_string()
        }
        fn asset_symbol(&self, id: &AssetId) -> String {
            format!("A{id}")
        }
        fn asset_precision(&self, _id: &AssetId) -> u8 {
            2
        }
        fn is_locked(&self) -> bool {
            true
        }
    }

    #[test]
    fn help_results_are_returned_verbatim() {
        let result = Variant::string("commands");
        assert_eq!(
            format_result("help", &result, &TestContext).unwrap(),
            Some("commands".to_string())
        );
    }

    #[test]
    fn unknown_commands_fall_back_to_json() {
        let result = Variant::uint64(3);
        assert_eq!(
            format_result("get_account_count", &result, &TestContext).unwrap(),
            None
        );
    }

    #[test]
    fn balances_are_pretty_printed() {
        let balance = Asset::new(12345, AssetId::new(3).unwrap());
        let result = Variant::array(vec![balance.to_variant(MAX_DEPTH).unwrap()]);
        let text = format_result("list_account_balances", &result, &TestContext)
            .unwrap()
            .unwrap();
        assert_eq!(text, "123.45 A1.3.3\n");
    }

    #[test]
    fn operation_details_round_trip() {
        let detail = OperationDetail {
            memo: "m".into(),
            description: "d".into(),
            op: OperationHistoryObject::default(),
        };
        let variant = detail.to_variant(MAX_DEPTH).unwrap();
        let back = OperationDetail::from_variant(&variant, MAX_DEPTH).unwrap();
        assert_eq!(back, detail);
    }
}
