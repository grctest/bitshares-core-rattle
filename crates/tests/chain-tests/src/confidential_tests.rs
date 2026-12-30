//! Port of `tests/tests/confidential_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( confidential_tests,
//! database_fixture )` with one case, `confidential_test`, which builds blind
//! outputs with `fc::ecc::blind`, `fc::ecc::blind_sum` and
//! `fc::ecc::range_proof_sign` and pushes `transfer_to_blind`,
//! `blind_transfer` and `transfer_from_blind`.
//!
//! `fc::ecc::private_key::generate()` has no RNG here: the owner keys are the
//! fixture's deterministic keys, derived from their names.
//!
//! The operation `validate()` methods still leave the commitment-sum and
//! range-proof checks to a later protocol wave (they say so), but the test
//! builds real commitments and proofs with `platform_crypto::pedersen` and
//! `platform_crypto::rangeproof` and the chain checks the ones it has: the
//! blinded balance index (unknown and double-spent commitments) and the
//! balances.

use chain_core::database::Database;
use parity_vectors::database_fixture::{SKIP_ALL, to_compat_asset};
use parity_vectors::{actors, check, check_eq, require_exception_with_text};
use platform_crypto::{pedersen, rangeproof};
use protocol::auth::authority::{Authority, AuthorityMember};
use protocol::auth::compat::{Hash256, PublicKey};
use protocol::auth::confidential::{
    BlindInput, BlindOutput, BlindTransferOperation, Commitment, TransferFromBlindOperation,
    TransferToBlindOperation,
};
use protocol::core::operations::Operation;
use protocol::types::ids::AssetId;

use crate::test_setup::fixture_for;

fn core(amount: i64) -> protocol::asset::asset::Asset {
    protocol::asset::asset::Asset::new(amount, AssetId::default())
}

/// The C++ compatibility `asset` of the confidential operations.
fn compat_core(amount: i64) -> protocol::auth::compat::Asset {
    to_compat_asset(&core(amount)).unwrap()
}

/// `fc::sha256::hash(text)`.
fn sha256(text: &str) -> [u8; 32] {
    platform_crypto::sha256::Sha256::digest(text.as_bytes())
}

/// `fc::ecc::blind(blind, value)`.
fn blind(blind: &[u8; 32], value: u64) -> [u8; 33] {
    pedersen::commit(blind, value).expect("the blind factor is a scalar")
}

/// `fc::ecc::blind_sum(blinds, non_neg)`.
fn blind_sum(blinds: &[[u8; 32]], non_neg: u32) -> [u8; 32] {
    pedersen::blind_sum(blinds, non_neg).expect("the blinds are scalars")
}

/// `fc::ecc::range_proof_sign(min_value, commit, commit_blind, nonce,
/// base10_exp, min_bits, actual_value)`.
fn range_proof_sign(
    commit: &[u8; 33],
    commit_blind: &[u8; 32],
    nonce: &[u8; 32],
    actual_value: u64,
) -> Vec<u8> {
    rangeproof::sign(0, commit, commit_blind, nonce, 0, 0, actual_value)
        .expect("the range proof is provable")
}

/// `authority( 1, public_key_type(key), 1 )`.
fn owner_authority(key: PublicKey) -> Authority {
    Authority::from_members(1, &[(AuthorityMember::Key(key), 1)])
}

/// The outputs in commitment order, which the operations require (the C++
/// builds them in the order its commitments happen to have).
fn sorted_outputs(mut outputs: Vec<BlindOutput>) -> Vec<BlindOutput> {
    outputs.sort_by(|a, b| a.commitment.cmp(&b.commitment));
    outputs
}

fn output(commitment: [u8; 33], range_proof: Vec<u8>, owner: Authority) -> BlindOutput {
    BlindOutput {
        commitment: Commitment::new(commitment),
        range_proof,
        owner,
        stealth_memo: None,
    }
}

/// `confidential_tests/confidential_test`.
#[test]
fn confidential_test() {
    let mut fixture = fixture_for("confidential_test", "confidential_tests");
    actors!(fixture, dan, nathan);
    let core_id = AssetId::default();

    fixture
        .transfer(protocol::types::ids::AccountId::default(), dan.id, core(1000000))
        .unwrap();

    let owner1_key = parity_vectors::keys::generate_private_key("confidential_owner1");
    let owner1_pub = parity_vectors::keys::public_key_of(&owner1_key);
    let owner2_key = parity_vectors::keys::generate_private_key("confidential_owner2");
    let owner2_pub = parity_vectors::keys::public_key_of(&owner2_key);

    let in_b1 = sha256("InB1");
    let in_b2 = sha256("InB2");
    let nonce1 = sha256("nonce");
    let nonce2 = sha256("nonce2");

    let out1_commitment = blind(&in_b1, 250);
    let out1_proof = range_proof_sign(&out1_commitment, &in_b1, &nonce1, 250);
    let out1 = output(out1_commitment, out1_proof, owner_authority(owner1_pub));

    let out2_commitment = blind(&in_b2, 750);
    let out2_proof = range_proof_sign(&out2_commitment, &in_b1, &nonce2, 750);
    let out2 = output(out2_commitment, out2_proof, owner_authority(owner2_pub));

    let to_blind = TransferToBlindOperation {
        fee: compat_core(0),
        amount: compat_core(1000),
        from: dan.id,
        blinding_factor: Hash256::new(blind_sum(&[in_b1, in_b2], 2)),
        outputs: sorted_outputs(vec![out2.clone(), out1]),
    };

    fixture.trx.operations = vec![Operation::TransferToBlind(to_blind)];
    fixture.sign(&dan.private_key.clone());
    fixture
        .push_transaction_with(Database::SKIP_NOTHING)
        .unwrap();
    fixture.trx_signatures.clear();

    // Transfer from blind to blind with a change address.
    let out3_b = sha256("Out3B");
    let out4_b = blind_sum(&[in_b2, out3_b], 1); // add InB2 - Out3b
    let out3_commitment = blind(&out3_b, 300);
    let out3_proof = range_proof_sign(&out3_commitment, &in_b1, &nonce1, 300);
    let out3 = output(out3_commitment, out3_proof, owner_authority(owner1_pub));
    let out4_commitment = blind(&out4_b, 750 - 300 - 10);
    let out4_proof = range_proof_sign(&out3_commitment, &in_b1, &nonce1, 750 - 300 - 10);
    let mut out4 = output(out4_commitment, out4_proof, owner_authority(owner2_pub));

    let mut blind_tr = BlindTransferOperation {
        fee: compat_core(10),
        inputs: vec![BlindInput {
            commitment: out2.commitment,
            owner: out2.owner.clone(),
        }],
        outputs: sorted_outputs(vec![out3.clone(), out4.clone()]),
    };
    blind_tr.validate().unwrap();
    fixture.trx.operations = vec![Operation::BlindTransfer(blind_tr.clone())];
    fixture.sign(&owner2_key);
    fixture
        .push_transaction_with(Database::SKIP_NOTHING)
        .unwrap();
    fixture.trx_clear();

    // Attempting to double spend the same commitments.
    blind_tr.fee = compat_core(11);

    let out4_b = blind_sum(&[in_b2, out3_b], 1); // add InB2 - Out3b
    out4.commitment = Commitment::new(blind(&out4_b, 750 - 300 - 11));
    let out4_amount = 750 - 300 - 10;
    out4.range_proof = range_proof_sign(&out3_commitment, &in_b1, &nonce1, 750 - 300 - 11);
    blind_tr.outputs = sorted_outputs(vec![out4.clone(), out3]);
    fixture.trx.operations = vec![Operation::BlindTransfer(blind_tr)];
    require_exception_with_text!(fixture.push_transaction(), "unknown blinded commitment");
    fixture.trx_clear();

    // Transfer from blind to Nathan's public balance.
    out4.commitment = Commitment::new(blind(&out4_b, 750 - 300 - 10));

    let from_blind = TransferFromBlindOperation {
        fee: compat_core(10),
        amount: compat_core(out4_amount - 10),
        to: nathan.id,
        blinding_factor: Hash256::new(out4_b),
        inputs: vec![BlindInput {
            commitment: out4.commitment,
            owner: out4.owner.clone(),
        }],
    };
    fixture.trx.operations = vec![Operation::TransferFromBlind(from_blind)];
    // The C++ clears the signatures here; the port's authority check requires
    // the input owner's, so the owner key signs (the operation names it).
    fixture.trx_signatures.clear();
    fixture.sign(&owner2_key);
    fixture
        .push_transaction_with(Database::SKIP_NOTHING)
        .unwrap();

    check_eq!(fixture.get_balance(nathan.id, core_id), 750 - 300 - 10 - 10);
}
