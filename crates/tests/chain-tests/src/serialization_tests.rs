//! Port of `tests/tests/serialization_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( operation_unit_tests,
//! database_fixture )`, so each case starts from a fresh chain database.
//!
//! `json_tests` parses two JSON numbers; `extension_serialization_test`
//! round-trips a `buyback_account_options` extension. The C++ cases log their
//! values with `ilog`; the port asserts the round trip instead, since a log
//! line is not a check.

use app_core::config_util::GRAPHENE_MAX_NESTED_OBJECTS;
use fc_base::variant::{FromVariant, ToVariant};
use fc_io::raw::{pack, unpack};
use parity_vectors::check_eq;
use protocol::auth::account::{AccountCreateOperation, BuybackAccountOptions};
use protocol::auth::compat::PublicKey;
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;
use protocol::ops::transfer::TransferOperation;
use protocol::types::ids::{AccountId, AssetId};

use crate::test_setup::fixture_for;

/// `operation_unit_tests/serialization_raw_test`.
#[test]
fn serialization_raw_test() {
    let mut fixture = fixture_for("serialization_raw_test", "operation_unit_tests");
    let _ = fixture.make_account("nathan", PublicKey::default());

    let op = TransferOperation {
        from: AccountId::new(1).unwrap(),
        to: AccountId::new(2).unwrap(),
        amount: protocol::asset::asset::Asset::new(100, AssetId::default()),
        ..TransferOperation::default()
    };
    fixture.trx.operations.push(Operation::Transfer(op));

    let signed = SignedTransaction::new(fixture.trx.clone(), fixture.trx_signatures.clone());
    let packed = pack(&signed).unwrap();
    let unpacked: SignedTransaction = unpack(&packed).unwrap();
    unpacked.validate().unwrap();
    check_eq!(fixture.digest().unwrap(), unpacked.digest().unwrap());
}

/// `operation_unit_tests/serialization_json_test`.
#[test]
fn serialization_json_test() {
    let mut fixture = fixture_for("serialization_json_test", "operation_unit_tests");
    let _ = fixture.make_account("nathan", PublicKey::default());

    let op = TransferOperation {
        from: AccountId::new(1).unwrap(),
        to: AccountId::new(2).unwrap(),
        amount: protocol::asset::asset::Asset::new(100, AssetId::default()),
        ..TransferOperation::default()
    };
    fixture.trx.operations.push(Operation::Transfer(op));

    let signed = SignedTransaction::new(fixture.trx.clone(), fixture.trx_signatures.clone());
    let packed = signed.to_variant(GRAPHENE_MAX_NESTED_OBJECTS).unwrap();
    let unpacked = SignedTransaction::from_variant(&packed, GRAPHENE_MAX_NESTED_OBJECTS).unwrap();
    unpacked.validate().unwrap();
    check_eq!(fixture.digest().unwrap(), unpacked.digest().unwrap());
}

/// `operation_unit_tests/json_tests`.
///
/// The C++ parses `"10.6 "` (a trailing space) and `"10.5"`, and only checks
/// that neither throws. Here each parse must return a variant.
#[test]
fn json_tests() {
    let first =
        fc_io::json::variants_from_string("10.6 ").expect("10.6 with a trailing space parses");
    let second = fc_io::json::variants_from_string("10.5").expect("10.5 parses");
    check_eq!(first.len(), 1);
    check_eq!(second.len(), 1);
}

/// `operation_unit_tests/extension_serialization_test`.
#[test]
fn extension_serialization_test() {
    let mut fixture = fixture_for("extension_serialization_test", "operation_unit_tests");
    let mut bbo = BuybackAccountOptions::default();
    bbo.asset_to_buy = AssetId::new(1000).unwrap();
    bbo.asset_to_buy_issuer = AccountId::new(2000).unwrap();
    bbo.markets.insert(AssetId::default());
    bbo.markets.insert(AssetId::new(777).unwrap());

    let mut create_op = fixture.make_account("rex", PublicKey::default());
    create_op.registrar = AccountId::new(1234).unwrap();
    create_op.extensions.value.buyback_options = Some(bbo);

    let packed = pack(&create_op).unwrap();
    let unpacked: AccountCreateOperation = unpack(&packed).unwrap();

    // The C++ only logs `original` and `unpacked`; the round trip is the check.
    check_eq!(unpacked, create_op);
}
