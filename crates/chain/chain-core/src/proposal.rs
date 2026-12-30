//! `proposal_object`: a partially approved transaction.
//!
//! Ported from `proposal_object.hpp` and `proposal_object.cpp`.

use std::collections::{BTreeMap, BTreeSet};

use protocol::auth::compat::PublicKey;
use protocol::core::transaction::Transaction;
use protocol::types::ids::{AccountId, ProposalId, ProposalKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::TimePointSec;
use crate::prelude::*;

crate::chain_object! {
    /// `proposal_object`.
    pub struct ProposalObject: ProposalKind {
        expiration_time: TimePointSec,
        review_period_time: Option<TimePointSec>,
        proposed_transaction: Transaction,
        required_active_approvals: FlatSet<AccountId>,
        available_active_approvals: FlatSet<AccountId>,
        required_owner_approvals: FlatSet<AccountId>,
        available_owner_approvals: FlatSet<AccountId>,
        available_key_approvals: FlatSet<PublicKey>,
        proposer: AccountId,
        fail_reason: String,
    }
}

impl ProposalObject {
    // `is_authorized_to_execute(db)` is deferred to the database wave: it runs
    // the authority verifier over the proposed operations, which needs the
    // custom-authority predicate machinery and the global parameters.
}

/// `required_approval_index`: account to the proposals that need or have its
/// approval.
#[derive(Clone, Debug, Default)]
pub struct RequiredApprovalIndex {
    pub account_to_proposals: BTreeMap<AccountId, BTreeSet<ProposalId>>,
    available_active_before_modify: FlatSet<AccountId>,
    available_owner_before_modify: FlatSet<AccountId>,
}

impl RequiredApprovalIndex {
    pub fn new() -> Self {
        Self::default()
    }

    fn remove(&mut self, account: AccountId, proposal: ProposalId) {
        if let Some(set) = self.account_to_proposals.get_mut(&account) {
            set.remove(&proposal);
            if set.is_empty() {
                self.account_to_proposals.remove(&account);
            }
        }
    }

    /// The C++ `insert_or_remove_delta`: merge two sorted sets, updating only
    /// the difference.
    fn insert_or_remove_delta(
        &mut self,
        proposal: ProposalId,
        before: &FlatSet<AccountId>,
        after: &FlatSet<AccountId>,
    ) {
        let mut b = before.iter().peekable();
        let mut a = after.iter().peekable();
        loop {
            match (b.peek(), a.peek()) {
                (None, None) => break,
                (Some(_), None) => {
                    self.remove(**b.peek().unwrap(), proposal);
                    b.next();
                }
                (None, Some(_)) => {
                    self.account_to_proposals
                        .entry(**a.peek().unwrap())
                        .or_default()
                        .insert(proposal);
                    a.next();
                }
                (Some(bv), Some(av)) => {
                    if bv < av {
                        self.remove(**bv, proposal);
                        b.next();
                    } else if av < bv {
                        self.account_to_proposals
                            .entry(**av)
                            .or_default()
                            .insert(proposal);
                        a.next();
                    } else {
                        b.next();
                        a.next();
                    }
                }
            }
        }
    }
}

impl SecondaryIndex for RequiredApprovalIndex {
    fn object_inserted(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let proposal = object
            .as_any()
            .downcast_ref::<ProposalObject>()
            .expect("the required approval index only sees proposals");
        let proposal_id = proposal.get_id();
        for account in [
            &proposal.required_active_approvals,
            &proposal.required_owner_approvals,
            &proposal.available_active_approvals,
            &proposal.available_owner_approvals,
        ] {
            for item in account.iter() {
                self.account_to_proposals
                    .entry(*item)
                    .or_default()
                    .insert(proposal_id);
            }
        }
        Ok(())
    }

    fn object_removed(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let proposal = object
            .as_any()
            .downcast_ref::<ProposalObject>()
            .expect("the required approval index only sees proposals");
        let proposal_id = proposal.get_id();
        for account in [
            &proposal.required_active_approvals,
            &proposal.required_owner_approvals,
            &proposal.available_active_approvals,
            &proposal.available_owner_approvals,
        ] {
            for item in account.iter() {
                self.remove(*item, proposal_id);
            }
        }
        Ok(())
    }

    fn about_to_modify(&mut self, before: &dyn Object) -> Result<(), IndexError> {
        let proposal = before
            .as_any()
            .downcast_ref::<ProposalObject>()
            .expect("the required approval index only sees proposals");
        self.available_active_before_modify = proposal.available_active_approvals.clone();
        self.available_owner_before_modify = proposal.available_owner_approvals.clone();
        Ok(())
    }

    fn object_modified(&mut self, after: &dyn Object) -> Result<(), IndexError> {
        let proposal = after
            .as_any()
            .downcast_ref::<ProposalObject>()
            .expect("the required approval index only sees proposals");
        let proposal_id = proposal.get_id();
        let before_active = self.available_active_before_modify.clone();
        let before_owner = self.available_owner_before_modify.clone();
        self.insert_or_remove_delta(
            proposal_id,
            &before_active,
            &proposal.available_active_approvals,
        );
        self.insert_or_remove_delta(
            proposal_id,
            &before_owner,
            &proposal.available_owner_approvals,
        );
        Ok(())
    }
}

crate::index_spec!(ByProposalExpiration for ProposalObject: (TimePointSec, ObjectIdType), OrderedUnique, "by_expiration", |o| (o.expiration_time, o.base.id));

crate::prelude::multi_index! {
    /// `proposal_multi_index_container`.
    pub struct ProposalIndices for ProposalObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_expiration: ordered_unique<(TimePointSec, ObjectIdType)> = ByProposalExpiration,
    }
}

/// `proposal_index`.
db_core::concrete_generic_index!(ProposalIndex, ProposalObject, ProposalIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn proposal_indices_and_round_trip() {
        let mut proposal = ProposalObject::default();
        proposal.base.id = ObjectIdType::new(1, 10, 3).unwrap();
        proposal.expiration_time = TimePointSec::new(50);
        proposal.proposer = AccountId::new(1).unwrap();
        proposal
            .required_active_approvals
            .insert(AccountId::new(2).unwrap());

        let mut indices = ProposalIndices::new();
        let id = indices.insert_object(proposal.clone()).unwrap();
        assert_eq!(
            indices.by_expiration.find(&(TimePointSec::new(50), id)),
            Some(&id)
        );

        let bytes = pack(&proposal).unwrap();
        assert_eq!(unpack::<ProposalObject>(&bytes).unwrap(), proposal);
        let variant = proposal.to_variant(30).unwrap();
        assert_eq!(
            <ProposalObject as FromVariant>::from_variant(&variant, 30).unwrap(),
            proposal
        );
    }

    #[test]
    fn required_approval_index_tracks_changes() {
        let mut proposal = ProposalObject::default();
        proposal.base.id = ObjectIdType::new(1, 10, 1).unwrap();
        proposal
            .required_active_approvals
            .insert(AccountId::new(2).unwrap());
        proposal
            .available_owner_approvals
            .insert(AccountId::new(3).unwrap());

        let mut index = RequiredApprovalIndex::new();
        index.object_inserted(&proposal).unwrap();
        assert!(index
            .account_to_proposals
            .get(&AccountId::new(2).unwrap())
            .unwrap()
            .contains(&proposal.get_id()));
        assert!(index
            .account_to_proposals
            .get(&AccountId::new(3).unwrap())
            .is_some());

        index.about_to_modify(&proposal).unwrap();
        proposal.available_owner_approvals = FlatSet::new();
        proposal
            .available_active_approvals
            .insert(AccountId::new(4).unwrap());
        index.object_modified(&proposal).unwrap();
        assert!(index
            .account_to_proposals
            .get(&AccountId::new(3).unwrap())
            .is_none());
        assert!(index
            .account_to_proposals
            .get(&AccountId::new(4).unwrap())
            .is_some());

        index.object_removed(&proposal).unwrap();
        assert!(index.account_to_proposals.is_empty());
    }
}
