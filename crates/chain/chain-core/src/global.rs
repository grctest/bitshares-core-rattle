//! Global chain state: the global property, dynamic global property and chain
//! property objects.
//!
//! Ported from `global_property_object.hpp` and `chain_property_object.hpp`
//! with their reflection in `small_objects.cpp`. These are singleton objects:
//! the C++ declares no `multi_index` for them.

use chain_types::impl_ids::{
    ChainPropertyKind, DynamicGlobalPropertyKind, GlobalPropertyKind,
};
use chain_types::immutable_chain_parameters::ImmutableChainParameters;
use protocol::chain_params::chain_parameters::ChainParameters;
use protocol::types::hash_types::{BlockIdType, ChainIdType};
use protocol::types::ids::{CommitteeMemberId, WitnessId};

use crate::helpers::{TimePointSec, Uint128};
use crate::prelude::*;

crate::chain_object! {
    /// `global_property_object`: parameters and the current witness and
    /// committee sets.
    pub struct GlobalPropertyObject: GlobalPropertyKind {
        parameters: ChainParameters,
        pending_parameters: Option<ChainParameters>,
        next_available_vote_id: u32 = 0,
        active_committee_members: Vec<CommitteeMemberId>,
        active_witnesses: FlatSet<WitnessId>,
    }
}

crate::chain_object! {
    /// `dynamic_global_property_object`: values recomputed during normal chain
    /// operations.
    pub struct DynamicGlobalPropertyObject: DynamicGlobalPropertyKind {
        head_block_number: u32 = 0,
        head_block_id: BlockIdType,
        time: TimePointSec,
        current_witness: WitnessId,
        next_maintenance_time: TimePointSec,
        last_vote_tally_time: TimePointSec,
        last_budget_time: TimePointSec,
        witness_budget: i64,
        total_pob: i64,
        total_inactive: i64,
        accounts_registered_this_interval: u32 = 0,
        recently_missed_count: u32 = 0,
        current_aslot: u64 = 0,
        recent_slots_filled: Uint128,
        dynamic_flags: u32 = 0,
        last_irreversible_block_num: u32 = 0,
    }
}

impl DynamicGlobalPropertyObject {
    /// `dynamic_global_property_object::maintenance_flag`.
    pub const MAINTENANCE_FLAG: u32 = 0x01;

    /// Whether maintenance was performed in the last applied block.
    pub fn maintenance_flag(&self) -> bool {
        self.dynamic_flags & Self::MAINTENANCE_FLAG != 0
    }
}

crate::chain_object! {
    /// `chain_property_object`: invariants fixed at genesis.
    pub struct ChainPropertyObject: ChainPropertyKind {
        chain_id: ChainIdType,
        immutable_parameters: ImmutableChainParameters,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use protocol::types::object_id::ObjectIdType;

    #[test]
    fn ids_and_defaults() {
        assert_eq!(GlobalPropertyObject::default().base.id.to_string(), "2.0.0");
        assert_eq!(
            DynamicGlobalPropertyObject::default().base.id.to_string(),
            "2.1.0"
        );
        assert_eq!(ChainPropertyObject::default().base.id.to_string(), "2.11.0");

        let dynamic = DynamicGlobalPropertyObject::default();
        assert_eq!(dynamic.head_block_number, 0);
        assert_eq!(dynamic.recent_slots_filled, Uint128(0));
        assert!(!dynamic.maintenance_flag());
    }

    #[test]
    fn dynamic_global_property_round_trips() {
        let mut object = DynamicGlobalPropertyObject::default();
        object.base.id = ObjectIdType::new(2, 1, 0).unwrap();
        object.head_block_number = 42;
        object.current_aslot = 100;
        object.recent_slots_filled = Uint128::new(u128::MAX);
        object.dynamic_flags = DynamicGlobalPropertyObject::MAINTENANCE_FLAG;
        assert!(object.maintenance_flag());

        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<DynamicGlobalPropertyObject>(&bytes).unwrap(), object);

        let variant = object.to_variant(20).unwrap();
        let restored: DynamicGlobalPropertyObject =
            FromVariant::from_variant(&variant, 20).unwrap();
        assert_eq!(restored, object);
        // The uint128 is a decimal string in JSON, as in the C++.
        assert_eq!(
            variant.get_object().unwrap().get("recent_slots_filled").unwrap().as_string().unwrap(),
            u128::MAX.to_string()
        );
    }

    #[test]
    fn global_property_holds_parameters() {
        let object = GlobalPropertyObject::default();
        assert!(object.active_committee_members.is_empty());
        assert!(object.active_witnesses.is_empty());
        assert_eq!(object.next_available_vote_id, 0);
        assert!(object.pending_parameters.is_none());

        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<GlobalPropertyObject>(&bytes).unwrap(), object);
    }

    #[test]
    fn chain_property_round_trips() {
        let mut object = ChainPropertyObject::default();
        object.chain_id = ChainIdType::hash(b"chain");
        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<ChainPropertyObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(10).unwrap();
        assert_eq!(
            <ChainPropertyObject as FromVariant>::from_variant(&variant, 10).unwrap(),
            object
        );
    }
}

db_core::concrete_simple_index!(GlobalPropertySimpleIndex, GlobalPropertyObject);

db_core::concrete_simple_index!(DynamicGlobalPropertySimpleIndex, DynamicGlobalPropertyObject);

db_core::concrete_simple_index!(ChainPropertySimpleIndex, ChainPropertyObject);
