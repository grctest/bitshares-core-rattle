//! The protocol exception hierarchy, ported from
//! `libraries/protocol/include/graphene/protocol/exceptions.hpp` and the
//! `FC_IMPLEMENT_EXCEPTION` calls in `libraries/protocol/small_ops.cpp`.
//!
//! `exceptions.hpp` is assigned to `protocol-core` by the crate map, but the
//! implementations live in `small_ops.cpp`, which this crate ports, and no
//! other crate has them yet. They are kept here until `protocol-core` lands.
//!
//! `fc-base` has no dynamic exception registry, so each C++ class becomes an
//! enum value with its code, name and default message, and
//! [`ProtocolExceptionKind::to_exception`] builds the matching
//! [`Exception`]. That is the same shape as `fc_base::exception::ExceptionKind`.

use fc_base::exception::Exception;

/// `protocol_exception`.
pub const PROTOCOL_EXCEPTION_CODE: i64 = 4_000_000;
/// `transaction_exception`.
pub const TRANSACTION_EXCEPTION_CODE: i64 = 4_010_000;
/// `tx_missing_active_auth`.
pub const TX_MISSING_ACTIVE_AUTH_CODE: i64 = 4_010_001;
/// `tx_missing_owner_auth`.
pub const TX_MISSING_OWNER_AUTH_CODE: i64 = 4_010_002;
/// `tx_missing_other_auth`.
pub const TX_MISSING_OTHER_AUTH_CODE: i64 = 4_010_003;
/// `tx_irrelevant_sig`.
pub const TX_IRRELEVANT_SIG_CODE: i64 = 4_010_004;
/// `tx_duplicate_sig`.
pub const TX_DUPLICATE_SIG_CODE: i64 = 4_010_005;
/// `invalid_committee_approval`.
pub const INVALID_COMMITTEE_APPROVAL_CODE: i64 = 4_010_006;
/// `insufficient_fee`.
pub const INSUFFICIENT_FEE_CODE: i64 = 4_010_007;

/// One class of the protocol exception hierarchy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProtocolExceptionKind {
    /// `protocol_exception`.
    Protocol,
    /// `transaction_exception`.
    Transaction,
    /// `tx_missing_active_auth`.
    TxMissingActiveAuth,
    /// `tx_missing_owner_auth`.
    TxMissingOwnerAuth,
    /// `tx_missing_other_auth`.
    TxMissingOtherAuth,
    /// `tx_irrelevant_sig`.
    TxIrrelevantSig,
    /// `tx_duplicate_sig`.
    TxDuplicateSig,
    /// `invalid_committee_approval`.
    InvalidCommitteeApproval,
    /// `insufficient_fee`.
    InsufficientFee,
}

impl ProtocolExceptionKind {
    /// Every kind, in code order.
    pub const ALL: [ProtocolExceptionKind; 9] = [
        ProtocolExceptionKind::Protocol,
        ProtocolExceptionKind::Transaction,
        ProtocolExceptionKind::TxMissingActiveAuth,
        ProtocolExceptionKind::TxMissingOwnerAuth,
        ProtocolExceptionKind::TxMissingOtherAuth,
        ProtocolExceptionKind::TxIrrelevantSig,
        ProtocolExceptionKind::TxDuplicateSig,
        ProtocolExceptionKind::InvalidCommitteeApproval,
        ProtocolExceptionKind::InsufficientFee,
    ];

    /// The C++ `code_value`.
    pub fn code(self) -> i64 {
        match self {
            ProtocolExceptionKind::Protocol => PROTOCOL_EXCEPTION_CODE,
            ProtocolExceptionKind::Transaction => TRANSACTION_EXCEPTION_CODE,
            ProtocolExceptionKind::TxMissingActiveAuth => TX_MISSING_ACTIVE_AUTH_CODE,
            ProtocolExceptionKind::TxMissingOwnerAuth => TX_MISSING_OWNER_AUTH_CODE,
            ProtocolExceptionKind::TxMissingOtherAuth => TX_MISSING_OTHER_AUTH_CODE,
            ProtocolExceptionKind::TxIrrelevantSig => TX_IRRELEVANT_SIG_CODE,
            ProtocolExceptionKind::TxDuplicateSig => TX_DUPLICATE_SIG_CODE,
            ProtocolExceptionKind::InvalidCommitteeApproval => INVALID_COMMITTEE_APPROVAL_CODE,
            ProtocolExceptionKind::InsufficientFee => INSUFFICIENT_FEE_CODE,
        }
    }

    /// The C++ class name.
    pub fn name(self) -> &'static str {
        match self {
            ProtocolExceptionKind::Protocol => "protocol_exception",
            ProtocolExceptionKind::Transaction => "transaction_exception",
            ProtocolExceptionKind::TxMissingActiveAuth => "tx_missing_active_auth",
            ProtocolExceptionKind::TxMissingOwnerAuth => "tx_missing_owner_auth",
            ProtocolExceptionKind::TxMissingOtherAuth => "tx_missing_other_auth",
            ProtocolExceptionKind::TxIrrelevantSig => "tx_irrelevant_sig",
            ProtocolExceptionKind::TxDuplicateSig => "tx_duplicate_sig",
            ProtocolExceptionKind::InvalidCommitteeApproval => "invalid_committee_approval",
            ProtocolExceptionKind::InsufficientFee => "insufficient_fee",
        }
    }

    /// The message that `FC_IMPLEMENT_EXCEPTION` gave the class.
    pub fn what(self) -> &'static str {
        match self {
            ProtocolExceptionKind::Protocol => "protocol exception",
            ProtocolExceptionKind::Transaction => "transaction validation exception",
            ProtocolExceptionKind::TxMissingActiveAuth => "missing required active authority",
            ProtocolExceptionKind::TxMissingOwnerAuth => "missing required owner authority",
            ProtocolExceptionKind::TxMissingOtherAuth => "missing required other authority",
            ProtocolExceptionKind::TxIrrelevantSig => "irrelevant signature included",
            ProtocolExceptionKind::TxDuplicateSig => "duplicate signature included",
            ProtocolExceptionKind::InvalidCommitteeApproval => {
                "committee account cannot directly approve transaction"
            }
            ProtocolExceptionKind::InsufficientFee => "insufficient fee",
        }
    }

    /// Look a kind up by its code.
    pub fn from_code(code: i64) -> Option<ProtocolExceptionKind> {
        ProtocolExceptionKind::ALL
            .iter()
            .copied()
            .find(|kind| kind.code() == code)
    }

    /// The `fc::exception` value that the C++ would throw.
    pub fn to_exception(self) -> Exception {
        Exception::with_details(self.code(), self.name(), self.what())
    }

    /// The same, with a formatted message replacing the default one.
    pub fn to_exception_with(self, message: impl Into<String>) -> Exception {
        Exception::with_details(self.code(), self.name(), message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_names_match_the_cpp() {
        assert_eq!(ProtocolExceptionKind::Protocol.code(), 4_000_000);
        assert_eq!(ProtocolExceptionKind::Transaction.code(), 4_010_000);
        assert_eq!(ProtocolExceptionKind::TxMissingActiveAuth.code(), 4_010_001);
        assert_eq!(ProtocolExceptionKind::InsufficientFee.code(), 4_010_007);
        assert_eq!(
            ProtocolExceptionKind::from_code(4_010_006),
            Some(ProtocolExceptionKind::InvalidCommitteeApproval)
        );
        assert_eq!(ProtocolExceptionKind::from_code(1), None);
        let exception = ProtocolExceptionKind::InsufficientFee.to_exception();
        assert_eq!(exception.code(), INSUFFICIENT_FEE_CODE);
        assert_eq!(exception.name(), "insufficient_fee");
        assert_eq!(exception.what(), "insufficient fee");
    }
}
