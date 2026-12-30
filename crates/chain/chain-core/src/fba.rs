//! The FBA accumulator object and the accumulator ids.
//!
//! Ported from `fba_object.hpp`, `fba_object.cpp` and `fba_accumulator_id.hpp`.

use chain_types::impl_ids::{FbaAccumulatorKind, FbaAccumulatorId as FbaAccumulatorObjectId};
use protocol::auth::special_authority::SpecialAuthority;
use protocol::types::ids::AssetId;
use protocol::types::object_id::ObjectIdType;
use protocol::types::permissions::IssuerPermissions;

use crate::account::AccountObject;
use crate::asset::AssetObject;
use crate::database::DatabaseView;
use crate::helpers::ShareType;
use crate::prelude::*;

/// `graphene_fba_accumulator_id_enum`: the FBA accumulators created at
/// genesis.
///
/// The C++ calls these ids `fba_accumulator_id_*`; they are slot numbers, not
/// object ids. The object id type is
/// [`FbaAccumulatorObjectId`](chain_types::impl_ids::FbaAccumulatorId).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum FbaAccumulatorSlot {
    /// `fba_accumulator_id_transfer_to_blind`.
    #[default]
    TransferToBlind = 0,
    /// `fba_accumulator_id_blind_transfer`.
    BlindTransfer = 1,
    /// `fba_accumulator_id_transfer_from_blind`.
    TransferFromBlind = 2,
    /// `fba_accumulator_id_count`.
    Count = 3,
}

/// The C++ constant names, kept for readers of the original.
pub const FBA_ACCUMULATOR_ID_TRANSFER_TO_BLIND: FbaAccumulatorSlot =
    FbaAccumulatorSlot::TransferToBlind;
pub const FBA_ACCUMULATOR_ID_BLIND_TRANSFER: FbaAccumulatorSlot =
    FbaAccumulatorSlot::BlindTransfer;
pub const FBA_ACCUMULATOR_ID_TRANSFER_FROM_BLIND: FbaAccumulatorSlot =
    FbaAccumulatorSlot::TransferFromBlind;
pub const FBA_ACCUMULATOR_ID_COUNT: FbaAccumulatorSlot = FbaAccumulatorSlot::Count;

crate::chain_object! {
    /// `fba_accumulator_object`: fees collected for an FBA mechanism.
    pub struct FbaAccumulatorObject: FbaAccumulatorKind {
        accumulated_fba_fees: ShareType,
        designated_asset: Option<AssetId>,
    }
}

impl FbaAccumulatorObject {
    /// `is_configured(db)`: whether the designated asset can pay out FBA fees.
    ///
    /// The C++ logs a reason with `ilog` before each `false`; there is no
    /// logging in this crate, so the reasons are only in the comments.
    pub fn is_configured<D: DatabaseView>(&self, db: &D) -> bool {
        let Some(designated_asset) = self.designated_asset else {
            // "designated asset was not configured"
            return false;
        };
        let Some(dasset) = db
            .find_object(designated_asset.to_object_id())
            .and_then(|object| object.as_any().downcast_ref::<AssetObject>())
        else {
            // "designated asset does not exist"
            return false;
        };
        if dasset.is_market_issued() {
            // "FBA is a BitAsset"
            return false;
        }

        let allowed_flags = IssuerPermissions::CHARGE_MARKET_FEE;
        if dasset.options.issuer_permissions & allowed_flags
            != dasset.options.issuer_permissions
        {
            // "Disallowed permissions enabled"
            return false;
        }
        if dasset.options.flags & allowed_flags != dasset.options.flags {
            // "Disallowed flags enabled"
            return false;
        }

        let Some(_buyback_account) = dasset.buyback_account else {
            // "designated asset does not have a buyback account"
            return false;
        };

        let Some(issuer_account) = db
            .find_object(dasset.issuer.to_object_id())
            .and_then(|object| object.as_any().downcast_ref::<AccountObject>())
        else {
            return false;
        };

        let owner_top = match &issuer_account.owner_special_authority {
            SpecialAuthority::TopHolders(authority) => authority,
            SpecialAuthority::NoSpecialAuthority(_) => {
                // "issuer has not set owner top_n control"
                return false;
            }
        };
        let active_top = match &issuer_account.active_special_authority {
            SpecialAuthority::TopHolders(authority) => authority,
            SpecialAuthority::NoSpecialAuthority(_) => {
                // "issuer has not set active top_n control"
                return false;
            }
        };
        if owner_top.asset != designated_asset {
            // "issuer's top_n_control is not set to designated asset"
            return false;
        }
        if active_top.asset != designated_asset {
            return false;
        }
        if issuer_account.top_n_control_flags
            != (AccountObject::TOP_N_CONTROL_OWNER | AccountObject::TOP_N_CONTROL_ACTIVE)
        {
            // "top_n control has not yet activated"
            return false;
        }
        true
    }
}

crate::prelude::multi_index! {
    /// The `by_id` index of FBA accumulators.
    pub struct FbaAccumulatorIndices for FbaAccumulatorObject {
        by_id: ordered_unique<ObjectIdType> = ById,
    }
}

/// The FBA accumulator index.
db_core::concrete_generic_index!(FbaAccumulatorIndex, FbaAccumulatorObject, FbaAccumulatorIndices);

/// The typed id of an FBA accumulator object (`2.16.x`).
pub type FbaAccumulatorObjectIdType = FbaAccumulatorObjectId;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::EmptyDatabase;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn ids_match_the_cpp_values() {
        assert_eq!(FbaAccumulatorSlot::TransferToBlind as u8, 0);
        assert_eq!(FbaAccumulatorSlot::BlindTransfer as u8, 1);
        assert_eq!(FbaAccumulatorSlot::TransferFromBlind as u8, 2);
        assert_eq!(FbaAccumulatorSlot::Count as u8, 3);
        assert_eq!(FBA_ACCUMULATOR_ID_COUNT, FbaAccumulatorSlot::Count);
    }

    #[test]
    fn accumulator_object_round_trips() {
        let mut object = FbaAccumulatorObject::default();
        object.base.id = ObjectIdType::new(2, 16, 1).unwrap();
        object.accumulated_fba_fees = 42;
        object.designated_asset = Some(AssetId::new(1).unwrap());
        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<FbaAccumulatorObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(5).unwrap();
        assert_eq!(
            <FbaAccumulatorObject as FromVariant>::from_variant(&variant, 5).unwrap(),
            object
        );
    }

    #[test]
    fn is_configured_needs_an_asset() {
        let object = FbaAccumulatorObject::default();
        assert!(!object.is_configured(&EmptyDatabase::default()));
        let mut object = FbaAccumulatorObject::default();
        object.designated_asset = Some(AssetId::new(1).unwrap());
        assert!(!object.is_configured(&EmptyDatabase::default()));
    }
}

db_core::concrete_simple_index!(FbaAccumulatorSimpleIndex, FbaAccumulatorObject);
