//! Per-operation memory and wire sizes, the `size_check_type_visitor` loop.
//!
//! The C++ visitor runs `op.set_which(i); op.visit(visitor)` for every
//! alternative and records `fc::get_typename<Type>::name()`, `sizeof(Type)`
//! and the packed size of a default value. `Operation::all_variants()` gives
//! the same default values in the same tag order, so [`operation_sizes`]
//! dispatches on the union and [`record`] measures the alternative it is
//! given.
//!
//! `sizeof` is the Rust layout ([`std::mem::size_of_val`]), not the C++ one;
//! the packed size is exact. The C++ stores everything in a global
//! `g_op_types` and sorts it later; here the list is returned and
//! [`sort_by_mem_size`] does the stable descending sort.

use fc_io::raw_fwd::{Error as PackError, Pack};
use protocol::core::operations::Operation;

/// One entry of the C++ `g_op_types` array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpSize {
    /// The union tag, `i` in the C++ loop.
    pub tag: usize,
    /// `fc::get_typename<Type>::name()`.
    pub name: String,
    /// `sizeof(Type)`.
    pub mem_size: usize,
    /// `fc::raw::pack(Type()).size()`.
    pub wire_size: u64,
}

/// The `size_check_type_visitor` for one alternative.
fn record<T: Pack + Sized>(
    out: &mut Vec<OpSize>,
    tag: usize,
    name: &str,
    value: &T,
) -> Result<(), PackError> {
    let wire_size = fc_io::raw::pack_size(value)? as u64;
    out.push(OpSize {
        tag,
        name: format!("graphene::protocol::{name}"),
        mem_size: std::mem::size_of_val(value),
        wire_size,
    });
    Ok(())
}

/// Visit every alternative of the union, in tag order.
pub fn operation_sizes() -> Result<Vec<OpSize>, PackError> {
    let mut out = Vec::with_capacity(Operation::count());
    for op in Operation::all_variants() {
        visit_operation(&mut out, &op)?;
    }
    Ok(out)
}

/// The `op.visit(size_check_type_visitor)` dispatch.
pub fn visit_operation(out: &mut Vec<OpSize>, op: &Operation) -> Result<(), PackError> {
    match op {
        Operation::Transfer(value) => record(out, op.which() as usize, "transfer_operation", value)?,
        Operation::LimitOrderCreate(value) => record(out, op.which() as usize, "limit_order_create_operation", value)?,
        Operation::LimitOrderCancel(value) => record(out, op.which() as usize, "limit_order_cancel_operation", value)?,
        Operation::CallOrderUpdate(value) => record(out, op.which() as usize, "call_order_update_operation", value)?,
        Operation::FillOrder(value) => record(out, op.which() as usize, "fill_order_operation", value)?,
        Operation::AccountCreate(value) => record(out, op.which() as usize, "account_create_operation", value)?,
        Operation::AccountUpdate(value) => record(out, op.which() as usize, "account_update_operation", value)?,
        Operation::AccountWhitelist(value) => record(out, op.which() as usize, "account_whitelist_operation", value)?,
        Operation::AccountUpgrade(value) => record(out, op.which() as usize, "account_upgrade_operation", value)?,
        Operation::AccountTransfer(value) => record(out, op.which() as usize, "account_transfer_operation", value)?,
        Operation::AssetCreate(value) => record(out, op.which() as usize, "asset_create_operation", value)?,
        Operation::AssetUpdate(value) => record(out, op.which() as usize, "asset_update_operation", value)?,
        Operation::AssetUpdateBitasset(value) => record(out, op.which() as usize, "asset_update_bitasset_operation", value)?,
        Operation::AssetUpdateFeedProducers(value) => record(out, op.which() as usize, "asset_update_feed_producers_operation", value)?,
        Operation::AssetIssue(value) => record(out, op.which() as usize, "asset_issue_operation", value)?,
        Operation::AssetReserve(value) => record(out, op.which() as usize, "asset_reserve_operation", value)?,
        Operation::AssetFundFeePool(value) => record(out, op.which() as usize, "asset_fund_fee_pool_operation", value)?,
        Operation::AssetSettle(value) => record(out, op.which() as usize, "asset_settle_operation", value)?,
        Operation::AssetGlobalSettle(value) => record(out, op.which() as usize, "asset_global_settle_operation", value)?,
        Operation::AssetPublishFeed(value) => record(out, op.which() as usize, "asset_publish_feed_operation", value)?,
        Operation::WitnessCreate(value) => record(out, op.which() as usize, "witness_create_operation", value)?,
        Operation::WitnessUpdate(value) => record(out, op.which() as usize, "witness_update_operation", value)?,
        Operation::ProposalCreate(value) => record(out, op.which() as usize, "proposal_create_operation", value)?,
        Operation::ProposalUpdate(value) => record(out, op.which() as usize, "proposal_update_operation", value)?,
        Operation::ProposalDelete(value) => record(out, op.which() as usize, "proposal_delete_operation", value)?,
        Operation::WithdrawPermissionCreate(value) => record(out, op.which() as usize, "withdraw_permission_create_operation", value)?,
        Operation::WithdrawPermissionUpdate(value) => record(out, op.which() as usize, "withdraw_permission_update_operation", value)?,
        Operation::WithdrawPermissionClaim(value) => record(out, op.which() as usize, "withdraw_permission_claim_operation", value)?,
        Operation::WithdrawPermissionDelete(value) => record(out, op.which() as usize, "withdraw_permission_delete_operation", value)?,
        Operation::CommitteeMemberCreate(value) => record(out, op.which() as usize, "committee_member_create_operation", value)?,
        Operation::CommitteeMemberUpdate(value) => record(out, op.which() as usize, "committee_member_update_operation", value)?,
        Operation::CommitteeMemberUpdateGlobalParameters(value) => record(out, op.which() as usize, "committee_member_update_global_parameters_operation", value)?,
        Operation::VestingBalanceCreate(value) => record(out, op.which() as usize, "vesting_balance_create_operation", value)?,
        Operation::VestingBalanceWithdraw(value) => record(out, op.which() as usize, "vesting_balance_withdraw_operation", value)?,
        Operation::WorkerCreate(value) => record(out, op.which() as usize, "worker_create_operation", value)?,
        Operation::Custom(value) => record(out, op.which() as usize, "custom_operation", value)?,
        Operation::Assert(value) => record(out, op.which() as usize, "assert_operation", value)?,
        Operation::BalanceClaim(value) => record(out, op.which() as usize, "balance_claim_operation", value)?,
        Operation::OverrideTransfer(value) => record(out, op.which() as usize, "override_transfer_operation", value)?,
        Operation::TransferToBlind(value) => record(out, op.which() as usize, "transfer_to_blind_operation", value)?,
        Operation::BlindTransfer(value) => record(out, op.which() as usize, "blind_transfer_operation", value)?,
        Operation::TransferFromBlind(value) => record(out, op.which() as usize, "transfer_from_blind_operation", value)?,
        Operation::AssetSettleCancel(value) => record(out, op.which() as usize, "asset_settle_cancel_operation", value)?,
        Operation::AssetClaimFees(value) => record(out, op.which() as usize, "asset_claim_fees_operation", value)?,
        Operation::FbaDistribute(value) => record(out, op.which() as usize, "fba_distribute_operation", value)?,
        Operation::BidCollateral(value) => record(out, op.which() as usize, "bid_collateral_operation", value)?,
        Operation::ExecuteBid(value) => record(out, op.which() as usize, "execute_bid_operation", value)?,
        Operation::AssetClaimPool(value) => record(out, op.which() as usize, "asset_claim_pool_operation", value)?,
        Operation::AssetUpdateIssuer(value) => record(out, op.which() as usize, "asset_update_issuer_operation", value)?,
        Operation::HtlcCreate(value) => record(out, op.which() as usize, "htlc_create_operation", value)?,
        Operation::HtlcRedeem(value) => record(out, op.which() as usize, "htlc_redeem_operation", value)?,
        Operation::HtlcRedeemed(value) => record(out, op.which() as usize, "htlc_redeemed_operation", value)?,
        Operation::HtlcExtend(value) => record(out, op.which() as usize, "htlc_extend_operation", value)?,
        Operation::HtlcRefund(value) => record(out, op.which() as usize, "htlc_refund_operation", value)?,
        Operation::CustomAuthorityCreate(value) => record(out, op.which() as usize, "custom_authority_create_operation", value)?,
        Operation::CustomAuthorityUpdate(value) => record(out, op.which() as usize, "custom_authority_update_operation", value)?,
        Operation::CustomAuthorityDelete(value) => record(out, op.which() as usize, "custom_authority_delete_operation", value)?,
        Operation::TicketCreate(value) => record(out, op.which() as usize, "ticket_create_operation", value)?,
        Operation::TicketUpdate(value) => record(out, op.which() as usize, "ticket_update_operation", value)?,
        Operation::LiquidityPoolCreate(value) => record(out, op.which() as usize, "liquidity_pool_create_operation", value)?,
        Operation::LiquidityPoolDelete(value) => record(out, op.which() as usize, "liquidity_pool_delete_operation", value)?,
        Operation::LiquidityPoolDeposit(value) => record(out, op.which() as usize, "liquidity_pool_deposit_operation", value)?,
        Operation::LiquidityPoolWithdraw(value) => record(out, op.which() as usize, "liquidity_pool_withdraw_operation", value)?,
        Operation::LiquidityPoolExchange(value) => record(out, op.which() as usize, "liquidity_pool_exchange_operation", value)?,
        Operation::SametFundCreate(value) => record(out, op.which() as usize, "samet_fund_create_operation", value)?,
        Operation::SametFundDelete(value) => record(out, op.which() as usize, "samet_fund_delete_operation", value)?,
        Operation::SametFundUpdate(value) => record(out, op.which() as usize, "samet_fund_update_operation", value)?,
        Operation::SametFundBorrow(value) => record(out, op.which() as usize, "samet_fund_borrow_operation", value)?,
        Operation::SametFundRepay(value) => record(out, op.which() as usize, "samet_fund_repay_operation", value)?,
        Operation::CreditOfferCreate(value) => record(out, op.which() as usize, "credit_offer_create_operation", value)?,
        Operation::CreditOfferDelete(value) => record(out, op.which() as usize, "credit_offer_delete_operation", value)?,
        Operation::CreditOfferUpdate(value) => record(out, op.which() as usize, "credit_offer_update_operation", value)?,
        Operation::CreditOfferAccept(value) => record(out, op.which() as usize, "credit_offer_accept_operation", value)?,
        Operation::CreditDealRepay(value) => record(out, op.which() as usize, "credit_deal_repay_operation", value)?,
        Operation::CreditDealExpired(value) => record(out, op.which() as usize, "credit_deal_expired_operation", value)?,
        Operation::LiquidityPoolUpdate(value) => record(out, op.which() as usize, "liquidity_pool_update_operation", value)?,
        Operation::CreditDealUpdate(value) => record(out, op.which() as usize, "credit_deal_update_operation", value)?,
        Operation::LimitOrderUpdate(value) => record(out, op.which() as usize, "limit_order_update_operation", value)?,
    }
    Ok(())
}

/// The C++ `std::stable_sort` over `mem_size`, descending.
pub fn sort_by_mem_size(entries: &mut [OpSize]) {
    entries.sort_by(|a, b| b.mem_size.cmp(&a.mem_size));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes() -> Vec<OpSize> {
        operation_sizes().expect("every operation packs")
    }

    #[test]
    fn every_operation_is_visited_once_in_tag_order() {
        let sizes = sizes();
        assert_eq!(sizes.len(), Operation::count());
        for (tag, entry) in sizes.iter().enumerate() {
            assert_eq!(entry.tag, tag);
            assert!(entry.name.starts_with("graphene::protocol::"));
        }
    }

    #[test]
    fn wire_size_is_the_packed_default() {
        let sizes = sizes();
        // The union adds its one-byte tag in front of the alternative.
        let transfer = fc_io::raw::pack(&Operation::Transfer(Default::default())).expect("packs");
        assert_eq!(sizes[0].name, "graphene::protocol::transfer_operation");
        assert_eq!(sizes[0].wire_size, transfer.len() as u64 - 1);
        assert_eq!(
            sizes[1].name,
            "graphene::protocol::limit_order_create_operation"
        );
        assert!(sizes[1].wire_size > sizes[0].wire_size);
    }

    #[test]
    fn every_wire_size_matches_packing_the_default_again() {
        for entry in sizes() {
            let op = Operation::all_variants()[entry.tag].clone();
            let packed = fc_io::raw::pack(&op).expect("packs");
            // The union itself prepends its tag, which the visitor's
            // alternative does not.
            assert_eq!(packed.len() as u64, entry.wire_size + 1);
        }
    }

    #[test]
    fn sorting_is_descending_and_stable() {
        let mut entries = sizes();
        sort_by_mem_size(&mut entries);
        for pair in entries.windows(2) {
            assert!(pair[0].mem_size >= pair[1].mem_size);
        }
        // Stable: equal memory sizes keep their tag order.
        for pair in entries.windows(2) {
            if pair[0].mem_size == pair[1].mem_size {
                assert!(pair[0].tag < pair[1].tag);
            }
        }
        assert_eq!(entries.len(), Operation::count());
    }
}
