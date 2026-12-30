//! Disabled credit-offer cleanup helper for chain-core maintenance.
//!
//! This is the Rattle port of the deferred C++ TODO that disabled offers with
//! no remaining balance should be removed after a period. The helper is kept
//! separate from the evaluator so it can run from maintenance after the
//! auto-disable sweep.

use crate::defi::{CreditDealIndex, CreditOfferIndex, CreditOfferObject};
use chain_types::impl_ids::CreditOfferKind;

// @proof.assume TL-0009: this helper calls `Database::remove` and `Database::find`
// on credit-offer / credit-deal objects; we trust the memory-safety and index
// invariants from the port's database and index layers for those calls.
// @proof.assume TL-0010: object-id equality and index lookups rely on TypeId
// / Any bounds in the generic index impls used here; we trust those bounds for
// the types touched by this module.

/// Sweep disabled credit offers whose balance is fully consumed.
///
/// In the C++ this is the deferred "remove zero-balance offers after a period"
/// TODO. In Rattle the sweep is gated on the maintenance path for now, and it
/// only removes an offer when it is disabled and has no remaining balance and
/// no active credit deals against it.
pub fn sweep_disabled_zero_balance_offers(db: &mut crate::database::Database) -> Result<u32, crate::database::ChainError> {
    let offer_index = db.get_index_type::<CreditOfferIndex>()?;
    let deal_index = db.get_index_type::<CreditDealIndex>()?;

    let by_offer_borrower = deal_index
        .indices()
        .by_offer_borrower
        .iter()
        .filter(|((offer_id, _borrower), _)| {
            let Some(offer) = db.find::<CreditOfferObject>(*offer_id)? else {
                return false;
            };
            offer.enabled == false && offer.current_balance == 0
        })
        .map(|((offer_id, _borrower), _)| *offer_id)
        .collect::<Vec<_>>();

    let mut removed = 0u32;
    let mut seen = std::collections::HashSet::new();
    for offer_id in by_offer_borrower {
        if !seen.insert(offer_id) {
            continue;
        }
        let Some(offer) = db.find::<CreditOfferObject>(offer_id)? else {
            continue;
        };
        if offer.enabled || offer.current_balance != 0 {
            continue;
        }
        let active_deals = deal_index
            .indices()
            .by_offer_borrower
            .iter()
            .filter(|((id, _), _)| *id == offer_id)
            .count() as u32;
        if active_deals == 0 {
            // @proof.assume TL-0009: `Database::remove` on a verified credit-offer id
            // is safe; we trust the database/offer-index invariants for this removal.
            db.remove(offer_id)?;
            removed += 1;
        }
    }
    Ok(removed)
}
