//! Port of the value structs that the Elasticsearch plugin reflects:
//! `operation_history_struct`, `block_struct`, `fee_struct`,
//! `transfer_struct`, `fill_struct`, `visitor_struct` and `bulk_struct` from
//! `libraries/plugins/elasticsearch/include/graphene/elasticsearch/elasticsearch_plugin.hpp`.
//!
//! Each `FC_REFLECT` becomes a [`ToVariant`] impl in the same field order, so
//! the JSON that is indexed has the C++ shape.

use chain_core::history::AccountHistoryObject;
use fc_base::time::TimePointSec;
use fc_base::variant::{check_max_depth, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

/// `operation_history_struct`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OperationHistoryStruct {
    /// `trx_in_block`.
    pub trx_in_block: u16,
    /// `op_in_trx`.
    pub op_in_trx: u16,
    /// `virtual_op`.
    pub virtual_op: u32,
    /// `is_virtual`.
    pub is_virtual: bool,
    /// `fee_payer`.
    pub fee_payer: AccountId,
    /// `op`: the operation JSON, when enabled.
    pub op: String,
    /// `operation_result`: the result JSON.
    pub operation_result: String,
    /// `op_object`: the adapted operation variant.
    pub op_object: Variant,
    /// `operation_result_object`: the adapted result variant.
    pub operation_result_object: Variant,
}

impl ToVariant for OperationHistoryStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("trx_in_block", self.trx_in_block.to_variant(child)?);
        object.set("op_in_trx", self.op_in_trx.to_variant(child)?);
        object.set("virtual_op", self.virtual_op.to_variant(child)?);
        object.set("is_virtual", self.is_virtual.to_variant(child)?);
        object.set("fee_payer", self.fee_payer.to_variant(child)?);
        object.set("op", self.op.to_variant(child)?);
        object.set("operation_result", self.operation_result.to_variant(child)?);
        object.set("op_object", self.op_object.to_variant(child)?);
        object.set(
            "operation_result_object",
            self.operation_result_object.to_variant(child)?,
        );
        Ok(object.as_variant())
    }
}

/// `block_struct`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockStruct {
    /// `block_num`.
    pub block_num: u32,
    /// `block_time`.
    pub block_time: TimePointSec,
    /// `trx_id`: the transaction id, empty for a virtual operation.
    pub trx_id: String,
}

impl ToVariant for BlockStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("block_num", self.block_num.to_variant(child)?);
        object.set("block_time", self.block_time.to_variant(child)?);
        object.set("trx_id", self.trx_id.to_variant(child)?);
        Ok(object.as_variant())
    }
}

/// `fee_struct`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeeStruct {
    /// `asset`.
    pub asset: AssetId,
    /// `asset_name`.
    pub asset_name: String,
    /// `amount`.
    pub amount: i64,
    /// `amount_units`.
    pub amount_units: f64,
}

impl ToVariant for FeeStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("asset", self.asset.to_variant(child)?);
        object.set("asset_name", self.asset_name.to_variant(child)?);
        object.set("amount", self.amount.to_variant(child)?);
        object.set("amount_units", self.amount_units.to_variant(child)?);
        Ok(object.as_variant())
    }
}

/// `transfer_struct`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransferStruct {
    /// `asset`.
    pub asset: AssetId,
    /// `asset_name`.
    pub asset_name: String,
    /// `amount`.
    pub amount: i64,
    /// `amount_units`.
    pub amount_units: f64,
    /// `from`.
    pub from: AccountId,
    /// `to`.
    pub to: AccountId,
}

impl ToVariant for TransferStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("asset", self.asset.to_variant(child)?);
        object.set("asset_name", self.asset_name.to_variant(child)?);
        object.set("amount", self.amount.to_variant(child)?);
        object.set("amount_units", self.amount_units.to_variant(child)?);
        object.set("from", self.from.to_variant(child)?);
        object.set("to", self.to.to_variant(child)?);
        Ok(object.as_variant())
    }
}

/// `fill_struct`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FillStruct {
    /// `order_id`.
    pub order_id: ObjectIdType,
    /// `account_id`.
    pub account_id: AccountId,
    /// `pays_asset_id`.
    pub pays_asset_id: AssetId,
    /// `pays_asset_name`.
    pub pays_asset_name: String,
    /// `pays_amount`.
    pub pays_amount: i64,
    /// `pays_amount_units`.
    pub pays_amount_units: f64,
    /// `receives_asset_id`.
    pub receives_asset_id: AssetId,
    /// `receives_asset_name`.
    pub receives_asset_name: String,
    /// `receives_amount`.
    pub receives_amount: i64,
    /// `receives_amount_units`.
    pub receives_amount_units: f64,
    /// `fill_price`.
    pub fill_price: f64,
    /// `fill_price_units`.
    pub fill_price_units: f64,
    /// `is_maker`.
    pub is_maker: bool,
}

impl ToVariant for FillStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("order_id", self.order_id.to_variant(child)?);
        object.set("account_id", self.account_id.to_variant(child)?);
        object.set("pays_asset_id", self.pays_asset_id.to_variant(child)?);
        object.set("pays_asset_name", self.pays_asset_name.to_variant(child)?);
        object.set("pays_amount", self.pays_amount.to_variant(child)?);
        object.set("pays_amount_units", self.pays_amount_units.to_variant(child)?);
        object.set("receives_asset_id", self.receives_asset_id.to_variant(child)?);
        object.set(
            "receives_asset_name",
            self.receives_asset_name.to_variant(child)?,
        );
        object.set("receives_amount", self.receives_amount.to_variant(child)?);
        object.set(
            "receives_amount_units",
            self.receives_amount_units.to_variant(child)?,
        );
        object.set("fill_price", self.fill_price.to_variant(child)?);
        object.set("fill_price_units", self.fill_price_units.to_variant(child)?);
        object.set("is_maker", self.is_maker.to_variant(child)?);
        Ok(object.as_variant())
    }
}

/// `visitor_struct`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VisitorStruct {
    /// `fee_data`.
    pub fee_data: FeeStruct,
    /// `transfer_data`.
    pub transfer_data: TransferStruct,
    /// `fill_data`.
    pub fill_data: FillStruct,
}

impl ToVariant for VisitorStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("fee_data", self.fee_data.to_variant(child)?);
        object.set("transfer_data", self.transfer_data.to_variant(child)?);
        object.set("fill_data", self.fill_data.to_variant(child)?);
        Ok(object.as_variant())
    }
}

/// `bulk_struct`: one document of the operation history index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BulkStruct {
    /// `account_history`.
    pub account_history: AccountHistoryObject,
    /// `operation_history`.
    pub operation_history: OperationHistoryStruct,
    /// `operation_type`.
    pub operation_type: i64,
    /// `operation_id_num`.
    pub operation_id_num: u64,
    /// `block_data`.
    pub block_data: BlockStruct,
    /// `additional_data`: the visitor data, when enabled.
    pub additional_data: Option<VisitorStruct>,
}

impl ToVariant for BulkStruct {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.set("account_history", self.account_history.to_variant(child)?);
        object.set("operation_history", self.operation_history.to_variant(child)?);
        object.set("operation_type", self.operation_type.to_variant(child)?);
        object.set("operation_id_num", self.operation_id_num.to_variant(child)?);
        object.set("block_data", self.block_data.to_variant(child)?);
        object.set("additional_data", self.additional_data.to_variant(child)?);
        Ok(object.as_variant())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::json;

    #[test]
    fn the_reflected_field_order_is_kept() {
        let mut history = OperationHistoryStruct::default();
        history.fee_payer = AccountId::new(3).unwrap();
        history.op = "[]".to_string();
        history.operation_result = "[]".to_string();
        let text = json::to_string(&history.to_variant(20).unwrap()).unwrap();
        assert_eq!(
            text,
            r#"{"trx_in_block":0,"op_in_trx":0,"virtual_op":0,"is_virtual":false,"fee_payer":"1.2.3","op":"[]","operation_result":"[]","op_object":null,"operation_result_object":null}"#
        );

        let bulk = BulkStruct::default();
        let text = json::to_string(&bulk.to_variant(20).unwrap()).unwrap();
        assert_eq!(
            text,
            r#"{"account_history":{"id":"2.9.0","account":"1.2.0","operation_id":"1.11.0","sequence":0,"next":"2.9.0"},"operation_history":{"trx_in_block":0,"op_in_trx":0,"virtual_op":0,"is_virtual":false,"fee_payer":"1.2.0","op":"","operation_result":"","op_object":null,"operation_result_object":null},"operation_type":0,"operation_id_num":0,"block_data":{"block_num":0,"block_time":"1970-01-01T00:00:00","trx_id":""},"additional_data":null}"#
        );
    }

    #[test]
    fn visitor_data_serializes_every_section() {
        let mut visitor = VisitorStruct::default();
        visitor.fee_data.asset = AssetId::new(1).unwrap();
        visitor.fee_data.asset_name = "USD".to_string();
        visitor.fee_data.amount = 100;
        visitor.fee_data.amount_units = 1.5;
        visitor.transfer_data.from = AccountId::new(2).unwrap();
        visitor.transfer_data.to = AccountId::new(3).unwrap();
        visitor.fill_data.is_maker = true;

        let variant = visitor.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        let fee = object.get("fee_data").unwrap();
        assert_eq!(fee.index_key("asset").unwrap().as_string().unwrap(), "1.3.1");
        assert_eq!(fee.index_key("asset_name").unwrap().as_string().unwrap(), "USD");
        assert_eq!(fee.index_key("amount").unwrap().as_int64().unwrap(), 100);
        assert_eq!(fee.index_key("amount_units").unwrap().as_double().unwrap(), 1.5);
        let transfer = object.get("transfer_data").unwrap();
        assert_eq!(transfer.index_key("from").unwrap().as_string().unwrap(), "1.2.2");
        assert_eq!(transfer.index_key("to").unwrap().as_string().unwrap(), "1.2.3");
        assert!(object
            .get("fill_data")
            .unwrap()
            .index_key("is_maker")
            .unwrap()
            .as_bool()
            .unwrap());
    }
}
