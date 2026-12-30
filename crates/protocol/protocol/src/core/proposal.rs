//! Proposal operations, ported from
//! `libraries/protocol/include/graphene/protocol/proposal.hpp` and
//! `libraries/protocol/proposal.cpp`.
//!
//! A proposal wraps a vector of operations ([`OpWrapper`]) and collects
//! approvals until it can execute. The three operations are the members of the
//! operation union at tags 22, 23 and 24.
//!
//! The serialized field order is the `FC_REFLECT` order, which for
//! `proposal_create_operation` differs from the C++ member declaration order
//! (`expiration_time` comes before `proposed_ops` on the wire).

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_io::raw::pack_size;
use crate::chain_params::chain_parameters::ChainParameters;
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::{AccountId, ProposalId};

use crate::core::base::{
    Asset, Authority, Extensions, FlatSet, ShareType, TimePointSec, assert_with,
    calculate_data_fee, pack_size_of,
};
use crate::core::operations::OpWrapper;

/// `proposal_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProposalCreateFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for ProposalCreateFeeParams {
    fn default() -> Self {
        ProposalCreateFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

impl crate::core::base::FeeParameters for ProposalCreateFeeParams {
    fn fee(&self) -> u64 {
        self.fee
    }
}

/// `proposal_create_operation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProposalCreateOperation {
    pub fee: Asset,
    pub fee_paying_account: AccountId,
    pub expiration_time: TimePointSec,
    pub proposed_ops: Vec<OpWrapper>,
    pub review_period_seconds: Option<u32>,
    pub extensions: Extensions,
}

crate::core::base::impl_reflected!(ProposalCreateOperation {
    fee,
    fee_paying_account,
    expiration_time,
    proposed_ops,
    review_period_seconds,
    extensions,
});

impl ProposalCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.fee_paying_account
    }

    /// `validate()`: at least one operation, and every one of them valid.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(
            !self.proposed_ops.is_empty(),
            "a proposal must contain at least one operation",
        )?;
        for wrapper in &self.proposed_ops {
            wrapper.op.validate()?;
        }
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &ProposalCreateFeeParams) -> Result<ShareType, Exception> {
        let data_fee = calculate_data_fee(pack_size_of(self)?, params.price_per_kbyte as u64)?;
        let total = params
            .fee
            .checked_add(data_fee)
            .ok_or_else(|| Exception::from_kind(fc_base::exception::ExceptionKind::Overflow))?;
        Ok(Safe::new(total as i64))
    }

    /// `committee_proposal(param, head_block_time)`: the expiration and review
    /// period that a committee proposal uses.
    pub fn committee_proposal(
        param: &ChainParameters,
        head_block_time: TimePointSec,
    ) -> ProposalCreateOperation {
        ProposalCreateOperation {
            expiration_time: TimePointSec(head_block_time.0 + param.maximum_proposal_lifetime),
            review_period_seconds: Some(param.committee_proposal_review_period),
            ..ProposalCreateOperation::default()
        }
    }
}

/// `proposal_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProposalUpdateFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for ProposalUpdateFeeParams {
    fn default() -> Self {
        ProposalUpdateFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

impl crate::core::base::FeeParameters for ProposalUpdateFeeParams {
    fn fee(&self) -> u64 {
        self.fee
    }
}

/// `proposal_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProposalUpdateOperation {
    pub fee: Asset,
    pub fee_paying_account: AccountId,
    pub proposal: ProposalId,
    pub active_approvals_to_add: FlatSet<AccountId>,
    pub active_approvals_to_remove: FlatSet<AccountId>,
    pub owner_approvals_to_add: FlatSet<AccountId>,
    pub owner_approvals_to_remove: FlatSet<AccountId>,
    pub key_approvals_to_add: FlatSet<crate::ops::common::PublicKey>,
    pub key_approvals_to_remove: FlatSet<crate::ops::common::PublicKey>,
    pub extensions: Extensions,
}

crate::core::base::impl_reflected!(ProposalUpdateOperation {
    fee,
    fee_paying_account,
    proposal,
    active_approvals_to_add,
    active_approvals_to_remove,
    owner_approvals_to_add,
    owner_approvals_to_remove,
    key_approvals_to_add,
    key_approvals_to_remove,
    extensions,
});

impl ProposalUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.fee_paying_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(
            !(self.active_approvals_to_add.is_empty()
                && self.active_approvals_to_remove.is_empty()
                && self.owner_approvals_to_add.is_empty()
                && self.owner_approvals_to_remove.is_empty()
                && self.key_approvals_to_add.is_empty()
                && self.key_approvals_to_remove.is_empty()),
            "at least one approval must be added or removed",
        )?;
        for account in self.active_approvals_to_add.iter() {
            assert_with(
                !self.active_approvals_to_remove.contains(account),
                "Cannot add and remove approval at the same time.",
            )?;
        }
        for account in self.owner_approvals_to_add.iter() {
            assert_with(
                !self.owner_approvals_to_remove.contains(account),
                "Cannot add and remove approval at the same time.",
            )?;
        }
        for key in self.key_approvals_to_add.iter() {
            assert_with(
                !self.key_approvals_to_remove.contains(key),
                "Cannot add and remove approval at the same time.",
            )?;
        }
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &ProposalUpdateFeeParams) -> Result<ShareType, Exception> {
        let data_fee = calculate_data_fee(pack_size_of(self)?, params.price_per_kbyte as u64)?;
        let total = params
            .fee
            .checked_add(data_fee)
            .ok_or_else(|| Exception::from_kind(fc_base::exception::ExceptionKind::Overflow))?;
        Ok(Safe::new(total as i64))
    }

    /// `get_required_authorities(o)`: one authority over every key whose
    /// approval is added or removed.
    pub fn get_required_authorities(&self, other: &mut Vec<Authority>) {
        let mut authority = Authority::new();
        for key in self
            .key_approvals_to_add
            .iter()
            .chain(self.key_approvals_to_remove.iter())
        {
            authority.add_key_authority(*key, 1);
        }
        authority.weight_threshold = authority.key_auths.len() as u32;
        if authority.weight_threshold > 0 {
            other.push(authority);
        }
    }

    /// `get_required_active_authorities(a)`.
    pub fn get_required_active_authorities(&self, active: &mut FlatSet<AccountId>) {
        for account in self.active_approvals_to_add.iter() {
            active.insert(*account);
        }
        for account in self.active_approvals_to_remove.iter() {
            active.insert(*account);
        }
    }

    /// `get_required_owner_authorities(a)`.
    pub fn get_required_owner_authorities(&self, owner: &mut FlatSet<AccountId>) {
        for account in self.owner_approvals_to_add.iter() {
            owner.insert(*account);
        }
        for account in self.owner_approvals_to_remove.iter() {
            owner.insert(*account);
        }
    }
}

/// `proposal_delete_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProposalDeleteFeeParams {
    pub fee: u64,
}

impl Default for ProposalDeleteFeeParams {
    fn default() -> Self {
        ProposalDeleteFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

impl crate::core::base::FeeParameters for ProposalDeleteFeeParams {
    fn fee(&self) -> u64 {
        self.fee
    }
}

/// `proposal_delete_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProposalDeleteOperation {
    pub fee: Asset,
    pub fee_paying_account: AccountId,
    pub using_owner_authority: bool,
    pub proposal: ProposalId,
    pub extensions: Extensions,
}

crate::core::base::impl_reflected!(ProposalDeleteOperation {
    fee,
    fee_paying_account,
    using_owner_authority,
    proposal,
    extensions,
});

impl ProposalDeleteOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.fee_paying_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::operations::Operation;
    use fc_base::variant::{FromVariant, ToVariant};
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::{AccountId, AssetId};

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    fn transfer_op() -> Operation {
        use crate::ops::transfer::TransferOperation;
        Operation::Transfer(TransferOperation {
            from: account(1),
            to: account(2),
            amount: asset(5),
            ..TransferOperation::default()
        })
    }

    #[test]
    fn create_wire_order_is_the_reflect_order() {
        let op = ProposalCreateOperation {
            fee: asset(7),
            fee_paying_account: account(3),
            expiration_time: TimePointSec::new(0x11223344),
            proposed_ops: vec![OpWrapper { op: transfer_op() }],
            review_period_seconds: None,
            extensions: Extensions::new(),
        };
        let bytes = pack(&op).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&7i64.to_le_bytes()); // fee
        expected.push(0); // fee asset id
        expected.push(3); // fee paying account
        expected.extend_from_slice(&0x11223344u32.to_le_bytes()); // expiration
        expected.push(1); // one proposed op
        expected.push(0); // transfer tag
        expected.extend_from_slice(&0i64.to_le_bytes()); // transfer fee
        expected.push(0); // fee asset id
        expected.push(1); // from
        expected.push(2); // to
        expected.extend_from_slice(&5i64.to_le_bytes()); // amount
        expected.push(0); // amount asset id
        expected.push(0); // no memo
        expected.push(0); // no extensions
        expected.push(0); // no review period
        expected.push(0); // no extensions
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<ProposalCreateOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn base_operation_defaults_on_the_union() {
        use crate::core::base::BaseOperation;
        let op = Operation::ProposalCreate(ProposalCreateOperation::default());
        // The default calculate_fee is just the fee.
        assert_eq!(
            op.calculate_fee(&ProposalCreateFeeParams::default())
                .unwrap()
                .get(),
            (20 * BLOCKCHAIN_PRECISION) as i64
        );
        // validate_parallel runs validate; an empty proposal fails.
        assert!(op.validate_parallel(0).is_err());
    }

    #[test]
    fn create_validates_that_ops_are_present_and_valid() {
        let mut op = ProposalCreateOperation::default();
        assert!(op.validate().is_err());
        op.proposed_ops.push(OpWrapper { op: transfer_op() });
        assert!(op.validate().is_ok());
        // An invalid operation inside the proposal fails its own validation.
        op.proposed_ops[0].op = Operation::Transfer(Default::default());
        assert!(op.validate().is_err());
    }

    #[test]
    fn create_fee_adds_the_packed_size() {
        let op = ProposalCreateOperation {
            proposed_ops: vec![OpWrapper { op: transfer_op() }],
            ..ProposalCreateOperation::default()
        };
        let params = ProposalCreateFeeParams::default();
        let size = pack_size(&op).unwrap() as u64;
        let expected = params.fee + size * params.price_per_kbyte as u64 / 1024;
        assert_eq!(op.calculate_fee(&params).unwrap().get(), expected as i64);
    }

    #[test]
    fn committee_proposal_sets_expiration_and_review_period() {
        let params = ChainParameters::new();
        let head = TimePointSec::new(1_000);
        let op = ProposalCreateOperation::committee_proposal(&params, head);
        assert_eq!(
            op.expiration_time.sec_since_epoch(),
            1_000 + params.maximum_proposal_lifetime
        );
        assert_eq!(
            op.review_period_seconds,
            Some(params.committee_proposal_review_period)
        );
        assert!(op.proposed_ops.is_empty());
    }

    #[test]
    fn update_validation_and_authorities() {
        let mut op = ProposalUpdateOperation::default();
        assert!(op.validate().is_err()); // nothing to approve

        op.active_approvals_to_add.insert(account(1));
        assert!(op.validate().is_ok());

        op.active_approvals_to_remove.insert(account(1));
        assert!(op.validate().is_err()); // add and remove at once

        op.active_approvals_to_add = FlatSet::new();
        op.active_approvals_to_remove = FlatSet::new();
        op.owner_approvals_to_add.insert(account(2));
        let mut active = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        op.get_required_active_authorities(&mut active);
        op.get_required_owner_authorities(&mut owner);
        op.get_required_authorities(&mut other);
        assert!(active.is_empty());
        assert_eq!(owner.as_slice(), &[account(2)]);
        assert!(other.is_empty());

        // Key approvals make one authority over all of them.
        use crate::ops::common::PublicKey;
        let key = PublicKey::new([0x02; 33]);
        op.key_approvals_to_add.insert(key);
        op.get_required_authorities(&mut other);
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].weight_threshold, 1);
        assert_eq!(other[0].key_auths.len(), 1);
    }

    #[test]
    fn update_and_delete_wire_round_trip() {
        let update = ProposalUpdateOperation {
            fee: asset(2),
            fee_paying_account: account(1),
            proposal: ProposalId::new(4).unwrap(),
            active_approvals_to_add: [account(5)].into_iter().collect(),
            ..ProposalUpdateOperation::default()
        };
        let bytes = pack(&update).unwrap();
        assert_eq!(unpack::<ProposalUpdateOperation>(&bytes).unwrap(), update);
        let variant = update.to_variant(20).unwrap();
        assert_eq!(
            ProposalUpdateOperation::from_variant(&variant, 20).unwrap(),
            update
        );

        let delete = ProposalDeleteOperation {
            fee: asset(1),
            fee_paying_account: account(2),
            using_owner_authority: true,
            proposal: ProposalId::new(6).unwrap(),
            extensions: Extensions::new(),
        };
        let bytes = pack(&delete).unwrap();
        assert_eq!(unpack::<ProposalDeleteOperation>(&bytes).unwrap(), delete);
        let variant = delete.to_variant(20).unwrap();
        assert_eq!(
            ProposalDeleteOperation::from_variant(&variant, 20).unwrap(),
            delete
        );
    }

    #[test]
    fn delete_only_checks_the_fee() {
        let mut op = ProposalDeleteOperation::default();
        assert!(op.validate().is_ok());
        op.fee = asset(-1);
        assert!(op.validate().is_err());
    }
}
