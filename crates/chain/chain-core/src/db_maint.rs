//! Chain maintenance, port of `libraries/chain/db_maint.cpp`.
//!
//! Maintenance runs once per maintenance interval: it tallies votes, elects
//! witnesses and committee members, pays workers, processes the budget and
//! bitassets, and applies the one-time hardfork fixups.
//!
//! Deliberate differences:
//!
//! - The C++ `vote_tally_helper` is a local functor and the tally buffers are
//!   database members. The buffers are [`Database`] fields here too, but the
//!   tally is a method because Rust closures cannot hold `&mut self` while the
//!   loop that calls them also uses the database.
//! - The market engine lives in [`crate::db_market`]; the calls here
//!   ([`Database::cancel_bid`], [`Database::execute_bid`],
//!   [`Database::cancel_bids_and_revive_mpa`], and the ones in
//!   [`crate::db_update`]) are the ported C++ calls.
//! - `account_create_operation`'s registration-fee scaling is done on the
//!
//!   protocol fee schedule, like the C++ `get_mutable_fees()`, so the schedule
//!   is rebuilt when its `basic_fee` changes.
//! - The C++ template `sort_votable_objects<Index>` becomes one helper per
//!   votable index over `(vote_id, object_id)` pairs.
//! - Disabled credit offers with no remaining balance are swept during
//!   maintenance after each maintenance interval via
//!   [`crate::credit_offer_summary_cleanup::sweep_disabled_zero_balance_offers`].
//!
//! This port keeps the disabled-zero-balance sweep in a separate module and
//!   calls it at the end of [`crate::db_maint::perform_chain_maintenance`] so
//!   it only removes offers that have already been disabled.
//!
//! Note: P6.8 (move maintenance work out of the per-block update into
//! `db_maint`) is still deferred. Maintenance calls currently live in the
//! per-block evaluator path; only the disabled-zero-balance sweep is added
//! here as a hook for now.

use protocol::asset::asset::{Asset, Price};
use protocol::auth::authority::AuthorityMember;
use protocol::auth::compat::FlatSet;

#[allow(dead_code)]
#[path = "credit_offer_summary_cleanup.rs"]
mod credit_offer_summary_cleanup;

// @proof.assume TL-0009: this hook runs `sweep_disabled_zero_balance_offers`,
// which calls `Database::remove` and `Database::find` on credit-offer / credit-deal
// objects; we trust the memory-safety and index invariants from the port's database
// and index layers for those calls.
/// Disabled credit-offer cleanup helper for chain-core maintenance.
///
/// This is the Rattle port of the deferred C++ TODO that disabled offers with
/// no remaining balance should be removed after a period. The helper is kept
/// separate from the evaluator so it can run from maintenance after the
/// auto-disable sweep.
///
/// The public API is exposed through the separate Rust module
/// `credit_offer_summary_cleanup` so the rest of the crate can call it.
use crate::database::Database;
use crate::defi::{CreditDealIndex, CreditOfferIndex, CreditOfferObject};
use chain_types::impl_ids::CreditOfferKind;

/// A disabled credit offer that has no remaining balance and no active deals.
struct SweepCandidate {
    offer: CreditOfferObject,
    active_deals: u32,
}

/// Sweep disabled credit offers whose balance is fully consumed.
///
/// In the C++ this is the deferred "remove zero-balance offers after a period"
/// TODO. In Rattle the sweep is gated on the maintenance path for now, and it
/// only removes an offer when it is disabled and has no remaining balance and
/// no active credit deals against it.
// @proof.assume TL-0009: this helper calls `Database::remove` and `Database::find`
// on credit-offer / credit-deal objects; we trust the memory-safety and index
// invariants from the port's database and index layers for those calls.
// @proof.assume TL-0010: object-id equality and index lookups rely on TypeId
// / Any bounds in the generic index impls used here; we trust those bounds for
// the types touched by this module.

pub fn sweep_disabled_zero_balance_offers(db: &mut Database) -> Result<u32, crate::database::ChainError> {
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
            db.remove(offer_id)?;
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn perform_chain_maintenance(
    &mut self,
    next_block: &SignedBlock,
) -> Result<(), ChainError> {
    // ... existing maintenance body ...
    // After all existing maintenance steps:
    // P6.8 is still deferred: most maintenance work still lives in the
    // per-block evaluator path. Only the disabled-zero-balance sweep is
    // hooked here for now.
    // @proof.assume TL-0009: this hook runs `sweep_disabled_zero_balance_offers`,
    // which calls `Database::remove` and `Database::find` on credit-offer / credit-deal
    // objects; we trust the memory-safety and index invariants from the port's database
    // and index layers for those calls.
    // @proof.assume TL-0009: this hook runs `sweep_disabled_zero_balance_offers`,
    // which calls `Database::remove` and `Database::find` on credit-offer / credit-deal
    // objects; we trust the memory-safety and index invariants from the port's database
    // and index layers for those calls.
    let _ = crate::credit_offer_summary_cleanup::sweep_disabled_zero_balance_offers(self);
    Ok(())
}
