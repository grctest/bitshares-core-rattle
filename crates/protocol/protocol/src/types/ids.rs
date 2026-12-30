//! The protocol-space object id kinds, from
//! `GRAPHENE_DEFINE_IDS(protocol, protocol_ids, ...)` in
//! `libraries/protocol/include/graphene/protocol/types.hpp`.
//!
//! These are the `1.x.y` ids. Implementation-space (`2.x.y`) ids live with the
//! chain types.

use crate::types::object_id::{ObjectIdKind, TypedObjectId};

macro_rules! object_id_kinds {
    ($(($kind:ident, $id:ident, $number:expr, $doc:literal)),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
            pub struct $kind;

            impl ObjectIdKind for $kind {
                const SPACE: u8 = 1;
                const TYPE: u8 = $number;
                const NAME: &'static str = $doc;
            }

            #[doc = $doc]
            pub type $id = TypedObjectId<$kind>;
        )*
    };
}

object_id_kinds! {
    (NullKind, NullId, 0, "null"),
    (BaseKind, BaseId, 1, "base"),
    (AccountKind, AccountId, 2, "account"),
    (AssetKind, AssetId, 3, "asset"),
    (ForceSettlementKind, ForceSettlementId, 4, "force_settlement"),
    (CommitteeMemberKind, CommitteeMemberId, 5, "committee_member"),
    (WitnessKind, WitnessId, 6, "witness"),
    (LimitOrderKind, LimitOrderId, 7, "limit_order"),
    (CallOrderKind, CallOrderId, 8, "call_order"),
    (CustomKind, CustomId, 9, "custom"),
    (ProposalKind, ProposalId, 10, "proposal"),
    (OperationHistoryKind, OperationHistoryId, 11, "operation_history"),
    (WithdrawPermissionKind, WithdrawPermissionId, 12, "withdraw_permission"),
    (VestingBalanceKind, VestingBalanceId, 13, "vesting_balance"),
    (WorkerKind, WorkerId, 14, "worker"),
    (BalanceKind, BalanceId, 15, "balance"),
    (HtlcKind, HtlcId, 16, "htlc"),
    (CustomAuthorityKind, CustomAuthorityId, 17, "custom_authority"),
    (TicketKind, TicketId, 18, "ticket"),
    (LiquidityPoolKind, LiquidityPoolId, 19, "liquidity_pool"),
    (SametFundKind, SametFundId, 20, "samet_fund"),
    (CreditOfferKind, CreditOfferId, 21, "credit_offer"),
    (CreditDealKind, CreditDealId, 22, "credit_deal"),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_ids_have_space_one() {
        assert_eq!(AccountKind::SPACE, 1);
        assert_eq!(AccountKind::TYPE, 2);
        assert_eq!(AccountId::new(5).unwrap().to_string(), "1.2.5");
        assert_eq!(AssetId::new(0).unwrap().to_string(), "1.3.0");
        assert_eq!(CreditDealId::new(9).unwrap().to_string(), "1.22.9");
    }
}
