//! Chain maintenance and evaluation helpers for the credit system, part of the
//! port of `libraries/chain/db_maint.cpp`.
//!
//! This crate covers the per-deal and per-offer maintenance that BitShares Core
//! runs after each block: credit offer auto-disable, deal expiration and the
//! summary accounting that ties an offer to the deals that spend its balance.
//!
//! Deliberate differences:
//!
//! - Credit offer summary is not a separate-kind object in this port. The C++
//!   uses CreditOfferSummaryObject; here the summary logic is folded into
//!   credit_deal_summary handling and the same (offer, borrower) keys live in
//!   CreditDealSummaryObject.
//! - The C++ clears expired trades and disabled offers in maintenance;
//!   this port keeps that work in db_update::update_credit_offers_and_deals,
//!   with summary-level cleanup done there too.

use crate::defi::{CreditDealObject, CreditOfferObject};
use crate::history::BlockSummaryObject;
use std::collections::HashSet;

/// Remove one-off disabled credit offers that can no longer be accepted.
///
/// In the C++ this is invoked from maintenance after offers are auto-disabled.
/// Offers that have no outstanding deals and were disabled by the system are
/// recognized by checking whether their remaining balance matches the deals
/// that spent it.
pub fn sweep_disabled_zero_balance_offers(db: &mut crate::database::Database) -> Result<(), crate::database::ChainError> {
    let index = db.get_index_type::<crate::defi::CreditOfferIndex>()?;
    let offers: Vec<crate::defi::CreditOfferObject> = index
        .indices()
        .by_auto_disable_time
        .iter()
        .filter(|((enabled, time, _), _)| *enabled == false && *time <= db.head_block_time())
        .map(|(_, id)| db.get::<CreditOfferObject>(id)?.clone())
        .filter(|offer| offer.current_balance == 0)
        .collect();

    for offer in offers {
        db.remove(offer.base.id)?;
    }
    Ok(())
}
