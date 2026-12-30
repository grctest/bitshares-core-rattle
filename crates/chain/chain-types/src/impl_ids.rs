//! The implementation-space object id kinds, from
//! `GRAPHENE_DEFINE_IDS(chain, implementation_ids, impl_, ...)` in
//! `libraries/chain/include/graphene/chain/types.hpp`.
//!
//! These are the `2.x.y` ids, which never appear on the wire.

use protocol::types::object_id::{ObjectIdKind, TypedObjectId};

macro_rules! impl_object_id_kinds {
    ($(($kind:ident, $id:ident, $number:expr, $doc:literal)),* $(,)?) => {
        $(
            #[doc = $doc]
            #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
            pub struct $kind;

            impl ObjectIdKind for $kind {
                const SPACE: u8 = 2;
                const TYPE: u8 = $number;
                const NAME: &'static str = $doc;
            }

            #[doc = $doc]
            pub type $id = TypedObjectId<$kind>;
        )*
    };
}

impl_object_id_kinds! {
    (GlobalPropertyKind, GlobalPropertyId, 0, "global_property"),
    (DynamicGlobalPropertyKind, DynamicGlobalPropertyId, 1, "dynamic_global_property"),
    (Reserved0Kind, Reserved0Id, 2, "reserved0"),
    (AssetDynamicDataKind, AssetDynamicDataId, 3, "asset_dynamic_data"),
    (AssetBitassetDataKind, AssetBitassetDataId, 4, "asset_bitasset_data"),
    (AccountBalanceKind, AccountBalanceId, 5, "account_balance"),
    (AccountStatisticsKind, AccountStatisticsId, 6, "account_statistics"),
    (TransactionHistoryKind, TransactionHistoryId, 7, "transaction_history"),
    (BlockSummaryKind, BlockSummaryId, 8, "block_summary"),
    (AccountHistoryKind, AccountHistoryId, 9, "account_history"),
    (BlindedBalanceKind, BlindedBalanceId, 10, "blinded_balance"),
    (ChainPropertyKind, ChainPropertyId, 11, "chain_property"),
    (WitnessScheduleKind, WitnessScheduleId, 12, "witness_schedule"),
    (BudgetRecordKind, BudgetRecordId, 13, "budget_record"),
    (SpecialAuthorityKind, SpecialAuthorityId, 14, "special_authority"),
    (BuybackKind, BuybackId, 15, "buyback"),
    (FbaAccumulatorKind, FbaAccumulatorId, 16, "fba_accumulator"),
    (CollateralBidKind, CollateralBidId, 17, "collateral_bid"),
    (CreditDealSummaryKind, CreditDealSummaryId, 18, "credit_deal_summary"),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implementation_ids_have_space_two() {
        assert_eq!(GlobalPropertyKind::SPACE, 2);
        assert_eq!(GlobalPropertyId::new(0).unwrap().to_string(), "2.0.0");
        assert_eq!(DynamicGlobalPropertyId::new(1).unwrap().to_string(), "2.1.1");
        assert_eq!(AssetDynamicDataId::new(9).unwrap().to_string(), "2.3.9");
        assert_eq!(CreditDealSummaryId::new(4).unwrap().to_string(), "2.18.4");
    }

    #[test]
    fn protocol_and_implementation_ids_do_not_collide() {
        use protocol::types::ids::AccountId;
        let account = AccountId::new(0).unwrap();
        let global = GlobalPropertyId::new(0).unwrap();
        assert_ne!(account.to_object_id().number, global.to_object_id().number);
        assert_eq!(account.to_object_id().space_type(), 0x0102);
        assert_eq!(global.to_object_id().space_type(), 0x0200);
    }
}
