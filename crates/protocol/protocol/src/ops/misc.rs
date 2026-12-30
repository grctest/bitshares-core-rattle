//! Miscellaneous operations, ported from
//! `libraries/protocol/include/graphene/protocol/assert.hpp` + `assert.cpp`,
//! `balance.hpp` (whose validation lives in `operations.cpp`), and
//! `ticket.hpp` + `ticket.cpp`.

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_io::varint::UnsignedInt;
use crate::auth::account::is_valid_name;
use crate::asset::asset_ops::is_valid_symbol;
use crate::auth::authority::{Authority, AuthorityMember};
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::{AccountId, AssetId, BalanceId, TicketId};

use crate::ops::common::{
    Asset, Extensions, FlatSet, OperationAuth, PublicKey, ShareType, assert_with,
};

crate::impl_hash_type!(BlockIdHash, 20);

/// `account_name_eq_lit_predicate`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountNameEqLitPredicate {
    pub account_id: AccountId,
    pub name: String,
}

crate::impl_op_codec!(AccountNameEqLitPredicate {
    account_id,
    name,
});

impl AccountNameEqLitPredicate {
    /// `validate()`: whether the name is a valid account name.
    pub fn validate(&self) -> bool {
        is_valid_name(&self.name)
    }
}

/// `asset_symbol_eq_lit_predicate`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetSymbolEqLitPredicate {
    pub asset_id: AssetId,
    pub symbol: String,
}

crate::impl_op_codec!(AssetSymbolEqLitPredicate {
    asset_id,
    symbol,
});

impl AssetSymbolEqLitPredicate {
    /// `validate()`: whether the symbol is a valid asset symbol.
    pub fn validate(&self) -> bool {
        is_valid_symbol(&self.symbol)
    }
}

/// `block_id_predicate`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockIdPredicate {
    /// `block_id_type` is `fc::ripemd160`.
    pub id: BlockIdHash,
}

crate::impl_op_codec!(BlockIdPredicate { id });

impl BlockIdPredicate {
    /// `validate()`: always true.
    pub fn validate(&self) -> bool {
        true
    }
}

// `predicate`, a `static_variant`. (the macro generates the type)
crate::impl_static_variant!(Predicate, AccountNameEqLit {
    AccountNameEqLit => 0 => AccountNameEqLitPredicate,
    AssetSymbolEqLit => 1 => AssetSymbolEqLitPredicate,
    BlockId => 2 => BlockIdPredicate,
});

impl Predicate {
    /// `validate()`: the predicate's own bool result.
    pub fn validate(&self) -> bool {
        match self {
            Predicate::AccountNameEqLit(value) => value.validate(),
            Predicate::AssetSymbolEqLit(value) => value.validate(),
            Predicate::BlockId(value) => value.validate(),
        }
    }
}

/// `assert_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssertFeeParams {
    pub fee: u64,
}

impl Default for AssertFeeParams {
    fn default() -> Self {
        AssertFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `assert_operation`: checks pre/post conditions without changing state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssertOperation {
    pub fee: Asset,
    pub fee_paying_account: AccountId,
    pub predicates: Vec<Predicate>,
    pub required_auths: FlatSet<AccountId>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(AssertOperation {
    fee,
    fee_paying_account,
    predicates,
    required_auths,
    extensions,
});

impl AssertOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.fee_paying_account
    }

    /// `validate()`.
    ///
    /// The C++ visits each predicate but discards its bool result, so only
    /// the fee is actually asserted here; the predicates are checked by the
    /// evaluator.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        for predicate in &self.predicates {
            let _ = predicate.validate();
        }
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`: the fee times the number of predicates.
    pub fn calculate_fee(&self, params: &AssertFeeParams) -> Result<ShareType, Exception> {
        // The C++ multiplies uint64_t (wrapping) and converts to share_type.
        Ok(Safe::new(
            params.fee.wrapping_mul(self.predicates.len() as u64) as i64,
        ))
    }
}

/// `balance_claim_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BalanceClaimFeeParams {}

/// `balance_claim_operation`: claim a balance object.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BalanceClaimOperation {
    pub fee: Asset,
    pub deposit_to_account: AccountId,
    pub balance_to_claim: BalanceId,
    pub balance_owner_key: PublicKey,
    pub total_claimed: Asset,
}

crate::impl_op_codec!(BalanceClaimOperation {
    fee,
    deposit_to_account,
    balance_to_claim,
    balance_owner_key,
    total_claimed,
});

impl BalanceClaimOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.deposit_to_account
    }

    /// `validate()`: from `operations.cpp`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee == Asset::default(), "fee must be zero")?;
        assert_with(
            self.balance_owner_key != PublicKey::default(),
            "balance owner key must not be the zero key",
        )?;
        Ok(())
    }

    /// `calculate_fee()`: always zero.
    pub fn calculate_fee(&self, _params: &BalanceClaimFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

impl OperationAuth for BalanceClaimOperation {
    fn fee_payer(&self) -> AccountId {
        self.deposit_to_account
    }

    /// `get_required_authorities(a)`: a one-of authority over the owner key.
    fn get_required_authorities(&self, authorities: &mut Vec<Authority>) {
        authorities.push(Authority::from_members(
            1,
            &[(AuthorityMember::Key(self.balance_owner_key), 1)],
        ));
    }
}

/// `ticket_type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TicketType {
    /// `liquid`.
    #[default]
    Liquid = 0,
    /// `lock_180_days`.
    Lock180Days = 1,
    /// `lock_360_days`.
    Lock360Days = 2,
    /// `lock_720_days`.
    Lock720Days = 3,
    /// `lock_forever`.
    LockForever = 4,
}

impl TicketType {
    /// `TICKET_TYPE_COUNT`.
    pub const COUNT: u64 = 5;

    /// The numeric value.
    pub fn value(self) -> u64 {
        self as u64
    }
}

/// `ticket_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TicketCreateFeeParams {
    pub fee: u64,
}

impl Default for TicketCreateFeeParams {
    fn default() -> Self {
        TicketCreateFeeParams {
            fee: 50 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `ticket_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TicketUpdateFeeParams {
    pub fee: u64,
}

impl Default for TicketUpdateFeeParams {
    fn default() -> Self {
        TicketUpdateFeeParams {
            fee: 50 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `ticket_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TicketCreateOperation {
    pub fee: Asset,
    pub account: AccountId,
    /// The target ticket type, an `fc::unsigned_int`.
    pub target_type: UnsignedInt,
    pub amount: Asset,
    pub extensions: Extensions,
}

crate::impl_op_codec!(TicketCreateOperation {
    fee,
    account,
    target_type: varuint,
    amount,
    extensions,
});

impl TicketCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.target_type.0 != TicketType::Liquid.value(),
            "Target type can not be liquid",
        )?;
        assert_with(
            self.target_type.0 < TicketType::COUNT,
            "Invalid target type",
        )?;
        assert_with(
            self.amount.amount > 0,
            "A positive amount is needed for creating a ticket",
        )?;
        assert_with(
            self.amount.asset_id == AssetId::default(),
            "Amount must be in BTS so far",
        )?;
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &TicketCreateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

/// `ticket_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TicketUpdateOperation {
    pub fee: Asset,
    pub ticket: TicketId,
    pub account: AccountId,
    /// The new target ticket type, an `fc::unsigned_int`.
    pub target_type: UnsignedInt,
    pub amount_for_new_target: Option<Asset>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(TicketUpdateOperation {
    fee,
    ticket,
    account,
    target_type: varuint,
    amount_for_new_target,
    extensions,
});

impl TicketUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "Fee should not be negative")?;
        assert_with(
            self.target_type.0 < TicketType::COUNT,
            "Invalid target type",
        )?;
        if let Some(amount) = &self.amount_for_new_target {
            assert_with(amount.amount > 0, "A positive amount is needed")?;
            assert_with(
                amount.asset_id == AssetId::default(),
                "Amount must be in BTS so far",
            )?;
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &TicketUpdateFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee as i64))
    }
}

crate::impl_operation_auth!(
    AssertOperation,
    TicketCreateOperation,
    TicketUpdateOperation,
);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    #[test]
    fn predicates_validate_their_literals() {
        let name = AccountNameEqLitPredicate {
            account_id: account(1),
            name: "valid-name".to_string(),
        };
        assert!(name.validate());
        assert!(!AccountNameEqLitPredicate {
            name: "-bad".to_string(),
            ..name
        }
        .validate());

        let symbol = AssetSymbolEqLitPredicate {
            asset_id: AssetId::default(),
            symbol: "USD".to_string(),
        };
        assert!(symbol.validate());
        assert!(!AssetSymbolEqLitPredicate {
            symbol: "u".to_string(),
            ..symbol
        }
        .validate());

        assert!(BlockIdPredicate::default().validate());
    }

    #[test]
    fn predicate_wire_is_tag_then_body() {
        let predicate = Predicate::AccountNameEqLit(AccountNameEqLitPredicate {
            account_id: account(3),
            name: "abc".to_string(),
        });
        let bytes = pack(&predicate).unwrap();
        assert_eq!(bytes, vec![0, 3, 3, b'a', b'b', b'c']);
        assert_eq!(unpack::<Predicate>(&bytes).unwrap(), predicate);

        let block = Predicate::BlockId(BlockIdPredicate {
            id: BlockIdHash([9; 20]),
        });
        let bytes = pack(&block).unwrap();
        assert_eq!(bytes.len(), 1 + 20);
        assert_eq!(bytes[0], 2);
        assert_eq!(unpack::<Predicate>(&bytes).unwrap(), block);
    }

    #[test]
    fn assert_validates_only_the_fee_and_scales_by_predicate_count() {
        let op = AssertOperation {
            fee: asset(0),
            predicates: vec![
                Predicate::AccountNameEqLit(AccountNameEqLitPredicate {
                    account_id: account(1),
                    name: "bad name".to_string(),
                }),
            ],
            ..AssertOperation::default()
        };
        // The predicate is invalid, but assert_operation::validate ignores it.
        assert!(op.validate().is_ok());
        let params = AssertFeeParams::default();
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 100_000);
        let two = AssertOperation {
            predicates: vec![Predicate::default(), Predicate::default()],
            ..op.clone()
        };
        assert_eq!(two.calculate_fee(&params).unwrap().get(), 200_000);
        assert_eq!(op.fee_payer(), AccountId::default());

        let mut negative = op;
        negative.fee = asset(-1);
        assert!(negative.validate().is_err());
    }

    #[test]
    fn balance_claim_checks_zero_fee_and_nonzero_key() {
        let op = BalanceClaimOperation {
            balance_owner_key: PublicKey::new([1; 33]),
            ..BalanceClaimOperation::default()
        };
        assert!(op.validate().is_ok());
        let mut zero_key = op.clone();
        zero_key.balance_owner_key = PublicKey::default();
        assert!(zero_key.validate().is_err());
        let mut nonzero_fee = op.clone();
        nonzero_fee.fee = asset(1);
        assert!(nonzero_fee.validate().is_err());

        assert_eq!(op.calculate_fee(&BalanceClaimFeeParams {}).unwrap().get(), 0);
        assert_eq!(op.fee_payer(), AccountId::default());

        let mut authorities = Vec::new();
        OperationAuth::get_required_authorities(&op, &mut authorities);
        assert_eq!(authorities.len(), 1);
        assert_eq!(authorities[0].weight_threshold, 1);
        assert_eq!(authorities[0].key_auths.len(), 1);

        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<BalanceClaimOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn ticket_create_validation_branches() {
        let mut op = TicketCreateOperation {
            fee: asset(0),
            target_type: UnsignedInt(TicketType::Lock180Days.value()),
            amount: asset(5),
            ..TicketCreateOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), AccountId::default());

        op.target_type = UnsignedInt(TicketType::Liquid.value());
        assert!(op.validate().is_err());
        op.target_type = UnsignedInt(TicketType::COUNT);
        assert!(op.validate().is_err());
        op.target_type = UnsignedInt(1);
        op.amount = asset(0);
        assert!(op.validate().is_err());
        op.amount = Asset::new(1, AssetId::new(3).unwrap());
        assert!(op.validate().is_err());
        op.amount = asset(1);
        op.fee = asset(-1);
        assert!(op.validate().is_err());

        // target_type is an unsigned_int: one LEB128 byte after the fee
        // (8 + 1) and the account (1).
        let bytes = pack(&op).unwrap();
        assert_eq!(bytes[10], 1);
        assert_eq!(unpack::<TicketCreateOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn ticket_update_validation_branches() {
        let mut op = TicketUpdateOperation {
            target_type: UnsignedInt(4),
            ..TicketUpdateOperation::default()
        };
        assert!(op.validate().is_ok());
        op.target_type = UnsignedInt(5);
        assert!(op.validate().is_err());
        op.target_type = UnsignedInt(4);
        op.amount_for_new_target = Some(asset(0));
        assert!(op.validate().is_err());
        op.amount_for_new_target = Some(asset(1));
        assert!(op.validate().is_ok());
        op.amount_for_new_target = Some(Asset::new(1, AssetId::new(2).unwrap()));
        assert!(op.validate().is_err());
        op.amount_for_new_target = None;
        op.fee = asset(-1);
        assert!(op.validate().is_err());
    }

    #[test]
    fn remaining_operations_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};
        let update = TicketUpdateOperation {
            fee: asset(1),
            ticket: TicketId::new(2).unwrap(),
            account: account(3),
            target_type: UnsignedInt(4),
            amount_for_new_target: Some(asset(5)),
            extensions: Extensions::new(),
        };
        assert_eq!(update.fee_payer(), account(3));
        let bytes = pack(&update).unwrap();
        assert_eq!(unpack::<TicketUpdateOperation>(&bytes).unwrap(), update);
        let variant = update.to_variant(20).unwrap();
        assert_eq!(TicketUpdateOperation::from_variant(&variant, 20).unwrap(), update);
        assert_eq!(
            update.calculate_fee(&TicketUpdateFeeParams::default()).unwrap().get(),
            5_000_000
        );

        let balance = BalanceClaimOperation {
            deposit_to_account: account(6),
            balance_to_claim: BalanceId::new(7).unwrap(),
            balance_owner_key: PublicKey::new([8; 33]),
            total_claimed: asset(9),
            ..BalanceClaimOperation::default()
        };
        let variant = balance.to_variant(20).unwrap();
        assert_eq!(BalanceClaimOperation::from_variant(&variant, 20).unwrap(), balance);

        let predicate = Predicate::AssetSymbolEqLit(AssetSymbolEqLitPredicate {
            asset_id: AssetId::new(2).unwrap(),
            symbol: "USD".to_string(),
        });
        let variant = predicate.to_variant(20).unwrap();
        assert_eq!(Predicate::from_variant(&variant, 20).unwrap(), predicate);
        assert_eq!(Predicate::default(), Predicate::AccountNameEqLit(AccountNameEqLitPredicate::default()));
        assert_eq!(Predicate::count(), 3);
    }
}
