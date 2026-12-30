//! Transfer-like operations, ported from
//! `libraries/protocol/include/graphene/protocol/transfer.hpp`,
//! `libraries/protocol/transfer.cpp`, `custom.hpp` and `custom.cpp`.
//!
//! The C++ `transfer_operation::validate` checks, in order: a non-negative
//! fee, different source and destination, and a positive amount. Its
//! `calculate_fee` adds the memo's data fee to the base fee.
//!
//! `memo_data`'s encryption needs secp256k1; see [`crate::ops::memo`].

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use crate::types::config::BLOCKCHAIN_PRECISION;
use crate::types::ids::AccountId;

use crate::ops::common::{
    Asset, CharVector, Extensions, FlatSet, OperationAuth, ShareType, assert_with,
    calculate_data_fee, pack_size_of, safe_error,
};
use crate::ops::memo::MemoData;

/// `transfer_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferFeeParams {
    pub fee: u64,
    /// Only required for large memos.
    pub price_per_kbyte: u32,
}

impl Default for TransferFeeParams {
    fn default() -> Self {
        TransferFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: (10 * BLOCKCHAIN_PRECISION) as u32,
        }
    }
}

/// `transfer_operation`: move an asset between two accounts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferOperation {
    pub fee: Asset,
    pub from: AccountId,
    pub to: AccountId,
    pub amount: Asset,
    pub memo: Option<MemoData>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(TransferOperation {
    fee,
    from,
    to,
    amount,
    memo,
    extensions,
});

impl TransferOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.from
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(self.from != self.to, "from and to must differ")?;
        assert_with(self.amount.amount > 0, "amount must be positive")?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &TransferFeeParams) -> Result<ShareType, Exception> {
        let mut core = Safe::new(params.fee as i64);
        if self.memo.is_some() {
            // The C++ packs the optional itself, so the presence byte counts.
            let data_fee =
                calculate_data_fee(pack_size_of(&self.memo)?, params.price_per_kbyte as u64)?;
            core = core.checked_add(Safe::new(data_fee as i64)).map_err(safe_error)?;
        }
        Ok(core)
    }
}

/// `override_transfer_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverrideTransferFeeParams {
    pub fee: u64,
    /// Only required for large memos.
    pub price_per_kbyte: u32,
}

impl Default for OverrideTransferFeeParams {
    fn default() -> Self {
        OverrideTransferFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

/// `override_transfer_operation`: an issuer moves an asset between accounts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverrideTransferOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    pub from: AccountId,
    pub to: AccountId,
    pub amount: Asset,
    pub memo: Option<MemoData>,
    pub extensions: Extensions,
}

crate::impl_op_codec!(OverrideTransferOperation {
    fee,
    issuer,
    from,
    to,
    amount,
    memo,
    extensions,
});

impl OverrideTransferOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee must not be negative")?;
        assert_with(self.from != self.to, "from and to must differ")?;
        assert_with(self.amount.amount > 0, "amount must be positive")?;
        assert_with(self.issuer != self.from, "issuer and from must differ")?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &OverrideTransferFeeParams) -> Result<ShareType, Exception> {
        let mut core = Safe::new(params.fee as i64);
        if self.memo.is_some() {
            // The C++ packs the optional itself, so the presence byte counts.
            let data_fee =
                calculate_data_fee(pack_size_of(&self.memo)?, params.price_per_kbyte as u64)?;
            core = core.checked_add(Safe::new(data_fee as i64)).map_err(safe_error)?;
        }
        Ok(core)
    }
}

/// `custom_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for CustomFeeParams {
    fn default() -> Self {
        CustomFeeParams {
            fee: BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

/// `custom_operation`: a generic payload for higher-level protocols.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomOperation {
    pub fee: Asset,
    pub payer: AccountId,
    pub required_auths: FlatSet<AccountId>,
    pub id: u16,
    pub data: CharVector,
}

crate::impl_op_codec!(CustomOperation {
    fee,
    payer,
    required_auths,
    id,
    data,
});

impl CustomOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.payer
    }

    /// `validate()`: the fee is strictly positive here, unlike most operations.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount > 0, "fee must be positive")?;
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &CustomFeeParams) -> Result<ShareType, Exception> {
        let data_fee = calculate_data_fee(pack_size_of(self)?, params.price_per_kbyte as u64)?;
        // The C++ adds two uint64_t values and converts to share_type.
        Ok(Safe::new(params.fee.wrapping_add(data_fee) as i64))
    }
}

impl OperationAuth for CustomOperation {
    fn fee_payer(&self) -> AccountId {
        self.payer
    }

    /// `get_required_active_authorities(auths)`: every required auth (the
    /// caller adds the fee payer).
    fn get_required_active_authorities(&self, auths: &mut FlatSet<AccountId>) {
        for account in self.required_auths.iter() {
            auths.insert(*account);
        }
    }

    /// `operation_get_required_auth` has a custom-operation overload that can
    /// skip the operation's own auths while keeping the fee payer.
    fn collect_required_authorities(
        &self,
        active: &mut FlatSet<AccountId>,
        owner: &mut FlatSet<AccountId>,
        other: &mut Vec<crate::auth::authority::Authority>,
        ignore_custom_operation_required_auths: bool,
    ) {
        active.insert(self.fee_payer());
        if ignore_custom_operation_required_auths {
            return;
        }
        self.get_required_active_authorities(active);
        self.get_required_owner_authorities(owner);
        self.get_required_authorities(other);
    }
}

crate::impl_operation_auth!(TransferOperation, OverrideTransferOperation);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};
    use crate::types::ids::AssetId;

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    #[test]
    fn transfer_wire_bytes_and_round_trip() {
        let op = TransferOperation {
            fee: asset(100),
            from: account(1),
            to: account(2),
            amount: asset(30),
            memo: None,
            extensions: Extensions::new(),
        };
        let bytes = pack(&op).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&100i64.to_le_bytes());
        expected.push(0); // asset_id 1.3.0
        expected.push(1);
        expected.push(2);
        expected.extend_from_slice(&30i64.to_le_bytes());
        expected.push(0); // amount asset_id
        expected.push(0); // no memo
        expected.push(0); // no extensions
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<TransferOperation>(&bytes).unwrap(), op);
    }

    #[test]
    fn transfer_validation_order_and_branches() {
        let mut op = TransferOperation {
            fee: asset(1),
            from: account(1),
            to: account(2),
            amount: asset(1),
            ..TransferOperation::default()
        };
        assert!(op.validate().is_ok());

        op.fee = asset(-1);
        assert!(op.validate().is_err());
        op.fee = asset(1);
        op.to = op.from;
        assert!(op.validate().is_err());
        op.to = account(2);
        op.amount = asset(0);
        assert!(op.validate().is_err());
        op.amount = asset(-5);
        assert!(op.validate().is_err());
    }

    #[test]
    fn transfer_fee_adds_the_memo_data_fee() {
        let params = TransferFeeParams::default();
        let mut op = TransferOperation::default();
        assert_eq!(op.calculate_fee(&params).unwrap().get(), 20 * 100_000);

        op.memo = Some(MemoData {
            nonce: 1,
            message: CharVector::from_bytes(vec![0; 8]),
            ..MemoData::default()
        });
        // The optional's presence byte plus 33 + 33 + 8 + (1 length byte + 8).
        let packed = fc_io::raw::pack_size(&op.memo).unwrap() as u64;
        assert_eq!(packed, 84);
        let expected = 20 * 100_000 + (packed * 10 * 100_000) / 1024;
        assert_eq!(op.calculate_fee(&params).unwrap().get(), expected as i64);
    }

    #[test]
    fn transfer_fee_payer_is_from() {
        let op = TransferOperation {
            from: account(9),
            ..TransferOperation::default()
        };
        assert_eq!(op.fee_payer(), account(9));
    }

    #[test]
    fn override_transfer_checks_issuer_and_fee_payer() {
        let mut op = OverrideTransferOperation {
            fee: asset(1),
            issuer: account(3),
            from: account(1),
            to: account(2),
            amount: asset(4),
            ..OverrideTransferOperation::default()
        };
        assert!(op.validate().is_ok());
        assert_eq!(op.fee_payer(), account(3));
        op.issuer = op.from;
        assert!(op.validate().is_err());
        // The fee params differ from transfer: price_per_kbyte is 10.
        assert_eq!(OverrideTransferFeeParams::default().price_per_kbyte, 10);
    }

    #[test]
    fn custom_requires_a_strictly_positive_fee_and_collects_auths() {
        let mut op = CustomOperation {
            fee: asset(1),
            payer: account(5),
            ..CustomOperation::default()
        };
        assert!(op.validate().is_ok());
        op.fee = asset(0);
        assert!(op.validate().is_err());
        op.fee = asset(-1);
        assert!(op.validate().is_err());
        assert_eq!(op.fee_payer(), account(5));

        op.required_auths.insert(account(7));
        op.required_auths.insert(account(6));
        let mut auths = FlatSet::new();
        let mut owner = FlatSet::new();
        let mut other = Vec::new();
        op.collect_required_authorities(&mut auths, &mut owner, &mut other, false);
        assert_eq!(auths.as_slice(), &[account(5), account(6), account(7)]);
        let mut ignored = FlatSet::new();
        op.collect_required_authorities(&mut ignored, &mut owner, &mut other, true);
        assert_eq!(ignored.as_slice(), &[account(5)]);
    }

    #[test]
    fn custom_fee_uses_the_packed_size() {
        let op = CustomOperation {
            fee: asset(1),
            payer: account(5),
            id: 3,
            data: CharVector::from_bytes(vec![1, 2, 3]),
            ..CustomOperation::default()
        };
        let params = CustomFeeParams::default();
        let size = fc_io::raw::pack_size(&op).unwrap() as u64;
        let expected = params.fee + (size * params.price_per_kbyte as u64) / 1024;
        assert_eq!(op.calculate_fee(&params).unwrap().get(), expected as i64);
    }

    #[test]
    fn transfer_variant_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};
        let op = TransferOperation {
            fee: asset(3),
            from: account(1),
            to: account(2),
            amount: asset(4),
            ..TransferOperation::default()
        };
        let variant = op.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 6);
        assert_eq!(TransferOperation::from_variant(&variant, 20).unwrap(), op);
    }

    #[test]
    fn override_transfer_wire_variant_fee_and_payer() {
        use fc_base::variant::{FromVariant, ToVariant};
        let op = OverrideTransferOperation {
            fee: asset(2),
            issuer: account(3),
            from: account(1),
            to: account(2),
            amount: asset(4),
            ..OverrideTransferOperation::default()
        };
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<OverrideTransferOperation>(&bytes).unwrap(), op);
        let variant = op.to_variant(20).unwrap();
        assert_eq!(
            OverrideTransferOperation::from_variant(&variant, 20).unwrap(),
            op
        );
        assert_eq!(
            op.calculate_fee(&OverrideTransferFeeParams::default())
                .unwrap()
                .get(),
            20 * 100_000
        );
        assert_eq!(op.fee_payer(), account(3));
    }

    #[test]
    fn custom_variant_round_trip() {
        use fc_base::variant::{FromVariant, ToVariant};
        let mut op = CustomOperation {
            fee: asset(1),
            payer: account(5),
            id: 2,
            data: CharVector::from_bytes(vec![0xde, 0xad]),
            ..CustomOperation::default()
        };
        op.required_auths.insert(account(6));
        let variant = op.to_variant(20).unwrap();
        assert_eq!(CustomOperation::from_variant(&variant, 20).unwrap(), op);
        let bytes = pack(&op).unwrap();
        let mut expected = 1i64.to_le_bytes().to_vec();
        expected.extend_from_slice(&[0, 5, 1, 6]); // fee asset id, payer, one required auth
        expected.extend_from_slice(&[2, 0]); // id, little endian
        expected.extend_from_slice(&[2, 0xde, 0xad]); // data length and bytes
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<CustomOperation>(&bytes).unwrap(), op);
    }
}
