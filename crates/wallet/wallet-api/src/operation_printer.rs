//! Operation descriptions for the wallet CLI and account history.
//!
//! Ports `operation_printer.cpp`. The C++ visitor has typed overloads for
//! about twenty operations and a template fallback that prints the operation
//! name, its fee payer and its fee; the same split is kept here. The wallet
//! data it needs (account names, asset symbols, memo decryption) is behind
//! [`OperationContext`], so the printer does not depend on a live wallet.

use fc_base::variant::{FromVariant, ToVariant, Variant};
use protocol::asset::asset::Asset;
use protocol::core::operations::Operation;
use protocol::ops::memo::MemoData;
use protocol::types::ids::{AccountId, AssetId};

/// The wallet lookups an operation description needs.
pub trait OperationContext {
    /// An account's name, or its id when it is unknown.
    fn account_name(&self, id: &AccountId) -> String;

    /// An asset's symbol, or its id when it is unknown.
    fn asset_symbol(&self, id: &AssetId) -> String;

    /// An asset's precision, 0 when unknown.
    fn asset_precision(&self, _id: &AssetId) -> u8 {
        0
    }

    /// Whether the wallet is locked, so memos cannot be read.
    fn is_locked(&self) -> bool;

    /// Decrypt a memo, empty when it cannot be decrypted.
    fn read_memo(&self, _memo: &MemoData) -> String {
        String::new()
    }

    /// `asset_object::amount_to_pretty_string`, from the symbol and
    /// precision.
    fn format_amount(&self, asset_id: &AssetId, amount: i64) -> String {
        let precision = self.asset_precision(asset_id);
        let scale = 10i64.pow(precision as u32);
        let mut text = (amount / scale).to_string();
        let decimals = (amount % scale).abs();
        if decimals != 0 {
            if amount < 0 && text == "0" {
                text = "-0".to_string();
            }
            let fraction = (scale + decimals).to_string();
            text.push('.');
            text.push_str(&fraction[1..]);
        }
        format!("{} {}", text, self.asset_symbol(asset_id))
    }

    /// `asset_object::amount_to_pretty_string`.
    fn format_asset(&self, amount: &Asset) -> String {
        self.format_amount(&amount.asset_id, amount.amount.value())
    }
}

/// A fee amount: the protocol has two `Asset` types, the reflected one and the
/// wire-compat one.
pub trait FeeLike {
    /// The asset id.
    fn fee_asset_id(&self) -> AssetId;
    /// The raw amount.
    fn fee_amount(&self) -> i64;
}

impl FeeLike for Asset {
    fn fee_asset_id(&self) -> AssetId {
        self.asset_id
    }

    fn fee_amount(&self) -> i64 {
        self.amount.value()
    }
}

impl FeeLike for protocol::auth::compat::Asset {
    fn fee_asset_id(&self) -> AssetId {
        self.asset_id
    }

    fn fee_amount(&self) -> i64 {
        self.amount
    }
}

/// A printed operation: the decrypted memo (if any) and the description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrintedOperation {
    /// The decrypted memo text.
    pub memo: String,
    /// The human-readable description.
    pub description: String,
}

/// `operation_printer`.
pub struct OperationPrinter<'a> {
    /// Wallet lookups.
    pub context: &'a dyn OperationContext,
    /// The operation's result, from the history object.
    pub result: Option<&'a Variant>,
    /// The block the operation is in.
    pub block_num: u32,
    /// The last irreversible block at print time.
    pub last_irreversible_block_num: u32,
}

impl<'a> OperationPrinter<'a> {
    /// A printer without a result.
    pub fn new(context: &'a dyn OperationContext) -> Self {
        OperationPrinter {
            context,
            result: None,
            block_num: 0,
            last_irreversible_block_num: 0,
        }
    }

    /// Print one operation.
    pub fn print(&self, op: &Operation) -> PrintedOperation {
        let mut text = String::new();
        let mut memo = String::new();
        match op {
            Operation::Transfer(o) => {
                text.push_str(&format!(
                    "Transfer {} from {} to {}",
                    self.context.format_asset(&o.amount),
                    self.context.account_name(&o.from),
                    self.context.account_name(&o.to)
                ));
                memo = self.print_memo(o.memo.as_ref(), &mut text);
                self.print_fee(&o.fee, &mut text);
            }
            Operation::AssetIssue(o) => {
                text.push_str(&format!(
                    "{} issue {} to {}",
                    self.context.account_name(&o.issuer),
                    self.context.format_asset(&o.asset_to_issue),
                    self.context.account_name(&o.issue_to_account)
                ));
                memo = self.print_memo(o.memo.as_ref(), &mut text);
                self.print_fee(&o.fee, &mut text);
            }
            Operation::LimitOrderCreate(o) => {
                text.push_str(&format!(
                    "Create limit order to sell {} for {}",
                    self.context.format_asset(&o.amount_to_sell),
                    self.context.format_asset(&o.min_to_receive)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::LimitOrderCancel(o) => {
                text.push_str(&format!("Cancel limit order {}", o.order));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::CallOrderUpdate(o) => {
                text.push_str(&format!(
                    "Adjust debt position with delta debt amount {} and delta collateral amount {}",
                    self.context.format_asset(&o.delta_debt),
                    self.context.format_asset(&o.delta_collateral)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::AccountCreate(o) => {
                text.push_str(&format!(
                    "Create Account '{}' with registrar {} and referrer {}",
                    o.name,
                    self.context.account_name(&o.registrar),
                    self.context.account_name(&o.referrer)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::AccountUpdate(o) => {
                text.push_str(&format!(
                    "Update Account '{}'",
                    self.context.account_name(&o.account)
                ));
                self.print_fee(&o.fee, &mut text);
            }
            Operation::AssetCreate(o) => {
                text.push_str("Create ");
                if o.bitasset_opts.is_some() {
                    text.push_str("BitAsset ");
                } else {
                    text.push_str("User-Issue Asset ");
                }
                text.push_str(&format!(
                    "'{}' with issuer {}",
                    o.symbol,
                    self.context.account_name(&o.issuer)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::AssetUpdate(o) => {
                text.push_str(&format!(
                    "Update asset '{}'",
                    self.context.asset_symbol(&o.asset_to_update)
                ));
                self.print_fee(&o.fee, &mut text);
            }
            Operation::AssetUpdateBitasset(o) => {
                text.push_str(&format!(
                    "Update bitasset options of '{}'",
                    self.context.asset_symbol(&o.asset_to_update)
                ));
                self.print_fee(&o.fee, &mut text);
            }
            Operation::AssetUpdateFeedProducers(o) => {
                text.push_str(&format!(
                    "Update price feed producers of asset {} to ",
                    self.context.asset_symbol(&o.asset_to_update)
                ));
                let names: Vec<String> = o
                    .new_feed_producers
                    .iter()
                    .map(|id| self.context.account_name(id))
                    .collect();
                text.push_str(&format!("[{}]", names.join(",")));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::AssetPublishFeed(o) => {
                text.push_str(&format!(
                    "Publish price feed {} / {}",
                    self.context.format_asset(&o.feed.settlement_price.base),
                    self.context.format_asset(&o.feed.settlement_price.quote)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::AssetFundFeePool(o) => {
                let amount = Asset::new(o.amount.value(), o.asset_id);
                text.push_str(&format!(
                    "Fund {} into asset fee pool of {}",
                    self.context.format_asset(&amount),
                    self.context.asset_symbol(&o.asset_id)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::AssetReserve(o) => {
                text.push_str(&format!(
                    "Reserve (burn) {}",
                    self.context.format_asset(&o.amount_to_reserve)
                ));
                self.print_fee(&o.fee, &mut text);
            }
            Operation::AssetSettle(o) => {
                text.push_str(&format!(
                    "Force-settle {}",
                    self.context.format_asset(&o.amount)
                ));
                self.print_fee(&o.fee, &mut text);
                self.print_result(&mut text);
            }
            Operation::ProposalUpdate(o) => {
                text.push_str(&format!("Update proposal {}", o.proposal));
                self.print_fee(&o.fee, &mut text);
            }
            Operation::HtlcCreate(o) => {
                let hash = match &o.preimage_hash {
                    protocol::ops::htlc::HtlcHash::Ripemd160(hash) => {
                        format!("RIPEMD160 {}", fc_crypto::hex::to_hex(&hash.0))
                    }
                    protocol::ops::htlc::HtlcHash::Sha1(hash) => {
                        format!("SHA1 {}", fc_crypto::hex::to_hex(&hash.0))
                    }
                    protocol::ops::htlc::HtlcHash::Sha256(hash) => {
                        format!("SHA256 {}", fc_crypto::hex::to_hex(&hash.0))
                    }
                    protocol::ops::htlc::HtlcHash::Hash160(hash) => {
                        format!("HASH160 {}", fc_crypto::hex::to_hex(&hash.0))
                    }
                };
                text.push_str(&format!(
                    "Create HTLC from {} to {} preimage hash: [{}] ",
                    self.context.account_name(&o.from),
                    self.context.account_name(&o.to),
                    hash
                ));
                self.print_memo(o.extensions.value.memo.as_ref(), &mut text);
                let pending = self.block_num as i64 - self.last_irreversible_block_num as i64;
                if pending > 0 {
                    text.push_str(&format!(" (pending {pending} blocks)"));
                }
                self.print_fee(&o.fee, &mut text);
            }
            Operation::HtlcRedeem(o) => {
                self.print_redeem(
                    &o.htlc_id.to_string(),
                    &self.context.account_name(&o.redeemer),
                    &o.preimage.0,
                    &o.fee,
                    &mut text,
                );
            }
            Operation::HtlcRedeemed(o) => {
                self.print_redeem(
                    &o.htlc_id.to_string(),
                    &self.context.account_name(&o.redeemer),
                    &o.preimage.0,
                    &o.fee,
                    &mut text,
                );
            }
            other => {
                // The C++ template fallback.
                text.push_str(other.variant_name());
                text.push(' ');
                text.push_str(&self.context.account_name(&other.fee_payer()));
                if let Some(fee) = operation_fee(other) {
                    self.print_fee(&fee, &mut text);
                }
                self.print_result(&mut text);
            }
        }
        PrintedOperation {
            memo,
            description: text,
        }
    }

    fn print_fee<F: FeeLike>(&self, fee: &F, text: &mut String) {
        text.push_str(&format!(
            "   (Fee: {})",
            self.context
                .format_amount(&fee.fee_asset_id(), fee.fee_amount())
        ));
    }

    fn print_result(&self, text: &mut String) {
        if let Some(result) = self.result {
            let printed = match result {
                Variant::Null => String::new(),
                Variant::String(value) => value.clone(),
                Variant::Object(object) => {
                    if object.contains("amount") && object.contains("asset_id") {
                        match Asset::from_variant(
                            result,
                            crate::objects::MAX_DEPTH,
                        ) {
                            Ok(amount) => self.context.format_asset(&amount),
                            Err(_) => fc_io::json::to_string(result).unwrap_or_default(),
                        }
                    } else {
                        fc_io::json::to_string(result).unwrap_or_default()
                    }
                }
                other => fc_io::json::to_string(other).unwrap_or_default(),
            };
            if !printed.is_empty() {
                text.push_str(&format!("   result: {printed}"));
            }
        }
    }

    fn print_memo(&self, memo: Option<&MemoData>, text: &mut String) -> String {
        let mut result = String::new();
        if let Some(memo) = memo {
            if self.context.is_locked() {
                text.push_str(" -- Unlock wallet to see memo.");
            } else {
                let decrypted = self.context.read_memo(memo);
                if decrypted.is_empty() {
                    text.push_str(" -- could not decrypt memo");
                } else {
                    text.push_str(&format!(" -- Memo: {decrypted}"));
                    result = decrypted;
                }
            }
        }
        result
    }

    fn print_preimage(&self, preimage: &[u8], text: &mut String) {
        if preimage.is_empty() {
            return;
        }
        text.push_str(" with preimage \"");
        for byte in preimage.iter().take(300) {
            text.push_str(&format!("{byte:02x}"));
        }
        if preimage.len() > 300 {
            text.push_str("...(truncated due to size)");
        }
        text.push('"');
    }

    fn print_redeem(
        &self,
        id: &str,
        redeemer: &str,
        preimage: &[u8],
        fee: &Asset,
        text: &mut String,
    ) {
        text.push_str(&format!("{redeemer} redeemed HTLC with id {id}"));
        self.print_preimage(preimage, text);
        self.print_fee(fee, text);
    }
}

/// The fee of an operation, through its JSON form.
fn operation_fee(op: &Operation) -> Option<Asset> {
    use fc_base::variant::ToVariant;
    let variant = op.to_variant(crate::objects::MAX_DEPTH).ok()?;
    let object = variant.get_object().ok()?;
    let fee = object.get("fee")?;
    Asset::from_variant(fee, crate::objects::MAX_DEPTH).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::operations::Operation;
    use protocol::ops::transfer::TransferOperation;

    struct TestContext;

    impl OperationContext for TestContext {
        fn account_name(&self, id: &AccountId) -> String {
            format!("acct({id})")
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
    fn transfer_description_has_amounts_and_names() {
        let mut op = TransferOperation::default();
        op.from = AccountId::new(17).unwrap();
        op.to = AccountId::new(18).unwrap();
        op.amount = Asset::new(12345, AssetId::new(3).unwrap());
        let printer = OperationPrinter::new(&TestContext);
        let printed = printer.print(&Operation::Transfer(op));
        assert_eq!(
            printed.description,
            "Transfer 123.45 A1.3.3 from acct(1.2.17) to acct(1.2.18)   (Fee: 0 A1.3.0)"
        );
    }

    #[test]
    fn a_locked_wallet_says_so_instead_of_the_memo() {
        let mut op = TransferOperation::default();
        op.memo = Some(MemoData::default());
        let printer = OperationPrinter::new(&TestContext);
        let printed = printer.print(&Operation::Transfer(op));
        assert!(printed.description.contains("-- Unlock wallet to see memo."));
        assert_eq!(printed.memo, "");
    }

    #[test]
    fn the_fallback_prints_the_operation_name() {
        let op = Operation::AssetUpdateIssuer(Default::default());
        let printer = OperationPrinter::new(&TestContext);
        let printed = printer.print(&op);
        assert!(printed.description.starts_with("AssetUpdateIssuer "));
    }
}
