//! Port of `tests/tests/authority_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( authority_tests, database_fixture )`.
//! Authority checking is chain-level, so every case uses [`DatabaseFixture`]
//! directly.
//!
//! ## Deterministic keys
//!
//! The C++ generates fresh keys with `private_key::generate()` in most cases,
//! and derives some from `private_key::regenerate(fc::digest("name"))`. There is
//! no RNG in the port, so a generated key is the fixture's deterministic
//! [`keys::generate_private_key`] of a seed naming the key's role, and a
//! regenerated one is the same helper of the digest text. The keys only ever
//! need to be distinct and consistent within a test, so the behavior is the
//! same; the seeds are documented at each use.
//!
//! ## Ported helpers
//!
//! The C++ `database_fixture` helpers map to the fixture's methods:
//! `create_account` to [`DatabaseFixture::create_account`], `fund(account)`
//! (whose C++ amount defaults to 500000 CORE) to [`fund`], `transfer` to
//! [`DatabaseFixture::transfer`], `sign(trx, key)` to
//! [`DatabaseFixture::sign`], `PUSH_TX` to
//! [`DatabaseFixture::push_transaction_with`] (`PUSH_TX(db, trx)` has skip
//! flags 0, `PUSH_TX(db, trx, ~0)` is [`DatabaseFixture::push_transaction`]),
//! `set_expiration` to [`parity_vectors::database_fixture::set_expiration`],
//! and `generate_blocks(timestamp)` to
//! [`DatabaseFixture::generate_blocks_until`] with its C++ defaults
//! (`miss_intermediate_blocks = true`, `skip = ~0`).
//!
//! Local `signed_transaction`s are [`SignedTransaction`]s, signed with
//! [`sign_tx`] (the protocol's `sign` over the chain id).
//!
//! ## Deliberate differences
//!
//! - `proposal_failure` checks the failure text of the proposal's
//!   `fail_reason`. The C++ expects it to start with `"Assert Exception"`,
//!   the name `fc` gives an `FC_ASSERT` failure; the port reports the same
//!   failure as a chain error, so the check is on
//!   `"chain exception: Insufficient Balance"`.
//! - `missing_owner_auth_test` rebuilds its `SignedTransaction` after the C++
//!   `tx.clear()`. The protocol's `SignedTransaction` caches the public keys
//!   recovered from its signatures, and neither `clear` nor
//!   `clear_signatures` invalidates that cache, so `get_signature_keys` would
//!   return stale keys. The cache is not part of the C++ transaction state, so
//!   a fresh value is the faithful equivalent. (The cache should be cleared
//!   in `protocol`, which this wave may not modify.)

use std::collections::BTreeSet;

use chain_core::database::{ChainError, Database};
use chain_core::global::GlobalPropertyObject;
use chain_core::hardfork::{
    hardfork_core_210_time, hardfork_core_214_time, hardfork_core_1479_time, hardfork_core_584_time,
};
use chain_core::prelude::AbstractObject;
use chain_core::proposal::ProposalObject;
use parity_vectors::actors;
use parity_vectors::database_fixture::{self, object_id_from_result, DatabaseFixture, SKIP_ALL};
use parity_vectors::keys;
use parity_vectors::{
    check, check_eq, check_lt, check_throw, graphene_require_throw, require, require_eq,
    require_throw,
};
use platform_crypto::ecc::PrivateKey;
use protocol::asset::asset::Asset;
use protocol::auth::account::AccountUpdateOperation;
use protocol::auth::authority::{Authority, AuthorityMember};
use protocol::auth::compat::{PublicKey, WeightType};
use protocol::core::base::TimePointSec;
use protocol::core::operations::{operation_get_required_authorities, Operation, OpWrapper};
use protocol::core::proposal::{
    ProposalCreateOperation, ProposalDeleteOperation, ProposalUpdateOperation,
};
use protocol::core::transaction::{ProcessedTransaction, SignedTransaction, Transaction};
use protocol::ops::exceptions::ProtocolExceptionKind;
use protocol::ops::transfer::TransferOperation;
use protocol::types::config::{COMMITTEE_ACCOUNT, TEMP_ACCOUNT};
use protocol::types::hash_types::ChainIdType;
use protocol::types::ids::{AccountId, AssetId, ProposalId};

use crate::test_setup::fixture_for;

// -- shared helpers --------------------------------------------------------

/// One day in seconds, for the C++ `fc::days(1).to_seconds()`.
const DAY: u32 = 24 * 60 * 60;

/// `asset(amount)` in the core asset.
fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `fund(account)`: the C++ default amount is 500000 CORE. Returns the
/// account's new balance.
fn fund(fixture: &mut DatabaseFixture, account: AccountId) -> i64 {
    fixture.fund(account, core(500_000)).unwrap()
}

/// The C++ variadic `authority(threshold, auth, weight, ...)`.
fn authority(threshold: u32, members: &[(AuthorityMember, WeightType)]) -> Authority {
    Authority::from_members(threshold, members)
}

/// A deterministic stand-in for `private_key::generate()`: the fixture key
/// derived from a seed naming the key's role.
fn private_key(seed: &str) -> PrivateKey {
    keys::generate_private_key(seed)
}

/// `key.get_public_key()`.
fn public_key(key: &PrivateKey) -> PublicKey {
    keys::public_key_of(key)
}

/// `authority(threshold, account_id_type(id), weight, ...)` member.
fn by_account(account: AccountId, weight: WeightType) -> (AuthorityMember, WeightType) {
    (AuthorityMember::Account(account), weight)
}

/// `authority(threshold, public_key_type(key), weight, ...)` member.
fn by_key(key: &PrivateKey, weight: WeightType) -> (AuthorityMember, WeightType) {
    (AuthorityMember::Key(public_key(key)), weight)
}

/// `time_point_sec + seconds`, as the C++ `fc::days`/`fc::hours` arithmetic.
fn seconds_later(time: TimePointSec, seconds: u32) -> TimePointSec {
    TimePointSec::from(time.0 + seconds)
}

/// `sign(tx, key)` for a local `signed_transaction`: the protocol's
/// `SignedTransaction::sign` over the chain id.
fn sign_tx(tx: &mut SignedTransaction, key: &PrivateKey, chain_id: &ChainIdType) {
    tx.sign(
        &protocol::core::transaction::PrivateKey(key.get_secret()),
        chain_id,
    )
    .unwrap();
}

/// `PUSH_TX(db, trx)` with the C++ default skip flags (0).
fn push(fixture: &mut DatabaseFixture) -> Result<ProcessedTransaction, ChainError> {
    fixture.push_transaction_with(Database::SKIP_NOTHING)
}

/// `PUSH_TX(db, trx, database::skip_transaction_dupe_check)`.
fn push_skip_dupe(fixture: &mut DatabaseFixture) -> Result<ProcessedTransaction, ChainError> {
    fixture.push_transaction_with(Database::SKIP_TRANSACTION_DUPE_CHECK)
}

/// The object id of the first operation result, as the C++ `.front()
/// .get<object_id_type>()`.
fn first_object_id(processed: ProcessedTransaction) -> protocol::types::object_id::ObjectIdType {
    object_id_from_result(
        processed
            .operation_results
            .into_iter()
            .next()
            .expect("an operation result"),
    )
    .expect("an object id result")
}

/// `pid(db)`: the proposal object of an id.
fn proposal(fixture: &DatabaseFixture, id: ProposalId) -> ProposalObject {
    fixture
        .db
        .get::<ProposalObject>(id.to_object_id())
        .unwrap()
        .clone()
}

/// `db.find(pid) != nullptr`.
fn proposal_exists(fixture: &DatabaseFixture, id: ProposalId) -> bool {
    fixture
        .db
        .find::<ProposalObject>(id.to_object_id())
        .unwrap()
        .is_some()
}

// -- test cases ------------------------------------------------------------

/// `authority_tests/simple_single_signature`.
#[test]
fn simple_single_signature() {
    let mut fixture = fixture_for("simple_single_signature", "authority_tests");
    let nathan_key = private_key("nathan");
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();
    let old_balance = fund(&mut fixture, nathan);

    fixture.trx.operations.push(Operation::Transfer(TransferOperation {
        from: nathan,
        to: AccountId::default(),
        amount: core(500),
        ..TransferOperation::default()
    }));
    fixture.sign(&nathan_key);
    push_skip_dupe(&mut fixture).unwrap();

    check_eq!(fixture.get_balance(nathan, AssetId::default()), old_balance - 500);
}

/// The body of `any_two_of_three`, also invoked by [`proposed_single_account`]
/// (the C++ `INVOKE(any_two_of_three)` runs it on the same fixture and then
/// clears `trx`).
fn pass_any_two_of_three(fixture: &mut DatabaseFixture) {
    let key1 = private_key("key1");
    let key2 = private_key("key2");
    let key3 = private_key("key3");
    let nathan = fixture
        .create_account("nathan", public_key(&key1))
        .unwrap();
    let old_balance = fund(fixture, nathan);

    let multi = authority(
        2,
        &[by_key(&key1, 1), by_key(&key2, 1), by_key(&key3, 1)],
    );
    let update = AccountUpdateOperation {
        account: nathan,
        active: Some(multi.clone()),
        owner: Some(multi),
        ..AccountUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::AccountUpdate(update));
    fixture.sign(&key1);
    push_skip_dupe(fixture).unwrap();
    fixture.trx_clear();

    let transfer = TransferOperation {
        from: nathan,
        to: AccountId::default(),
        amount: core(500),
        ..TransferOperation::default()
    };
    fixture.trx.operations.push(Operation::Transfer(transfer));
    fixture.sign(&key1);
    graphene_require_throw!(push_skip_dupe(fixture));
    fixture.sign(&key2);
    push_skip_dupe(fixture).unwrap();
    check_eq!(fixture.get_balance(nathan, AssetId::default()), old_balance - 500);

    fixture.trx_signatures.clear();
    fixture.sign(&key2);
    fixture.sign(&key3);
    push_skip_dupe(fixture).unwrap();
    check_eq!(fixture.get_balance(nathan, AssetId::default()), old_balance - 1000);

    fixture.trx_signatures.clear();
    fixture.sign(&key1);
    fixture.sign(&key3);
    push_skip_dupe(fixture).unwrap();
    check_eq!(fixture.get_balance(nathan, AssetId::default()), old_balance - 1500);

    fixture.trx_signatures.clear();
    // sign(trx, fc::ecc::private_key::generate()); -- a random key, replaced by
    // the deterministic keys above.
    fixture.sign(&key3);
    graphene_require_throw!(push_skip_dupe(fixture));
    check_eq!(fixture.get_balance(nathan, AssetId::default()), old_balance - 1500);
}

/// `authority_tests/any_two_of_three`.
#[test]
fn any_two_of_three() {
    let mut fixture = fixture_for("any_two_of_three", "authority_tests");
    pass_any_two_of_three(&mut fixture);
}

/// `authority_tests/recursive_accounts`.
#[test]
fn recursive_accounts() {
    let mut fixture = fixture_for("recursive_accounts", "authority_tests");
    let parent1_key = private_key("parent1");
    let parent2_key = private_key("parent2");

    let parent1 = fixture
        .create_account("parent1", public_key(&parent1_key))
        .unwrap();
    let parent2 = fixture
        .create_account("parent2", public_key(&parent2_key))
        .unwrap();

    // Creating the child account that requires both parents to approve.
    {
        let mut make_child_op = fixture.make_account("child", public_key(&parent1_key));
        let both = authority(2, &[by_account(parent1, 1), by_account(parent2, 1)]);
        make_child_op.owner = both.clone();
        make_child_op.active = both;
        fixture
            .trx
            .operations
            .push(Operation::AccountCreate(make_child_op));
        fixture.push_transaction().unwrap();
        fixture.trx.operations.clear();
    }

    let child = fixture.get_account("child").unwrap();
    let old_balance = fund(&mut fixture, child);

    let mut op = TransferOperation {
        from: child,
        amount: core(500),
        ..TransferOperation::default()
    };

    // No signatures, should fail.
    fixture.trx.operations.push(Operation::Transfer(op.clone()));
    graphene_require_throw!(push_skip_dupe(&mut fixture));

    // parent1 only, should fail.
    fixture.sign(&parent1_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));
    fixture.trx_signatures.clear();

    // parent2 only, should fail.
    fixture.sign(&parent2_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));

    // Both parents, should succeed.
    fixture.sign(&parent1_key);
    push_skip_dupe(&mut fixture).unwrap();
    check_eq!(fixture.get_balance(child, AssetId::default()), old_balance - 500);
    fixture.trx_clear();

    // Adding a key for the child that can override the parents.
    let child_key = private_key("child_key");
    {
        let update = AccountUpdateOperation {
            account: child,
            active: Some(authority(
                2,
                &[
                    by_account(parent1, 1),
                    by_account(parent2, 1),
                    by_key(&child_key, 2),
                ],
            )),
            ..AccountUpdateOperation::default()
        };
        fixture.trx.operations.push(Operation::AccountUpdate(update));
        fixture.sign(&parent1_key);
        fixture.sign(&parent2_key);
        push_skip_dupe(&mut fixture).unwrap();
        require_eq!(fixture.account(child).unwrap().active.num_auths(), 3);
        fixture.trx_clear();
    }

    op.from = child;
    op.to = AccountId::default();
    op.amount = core(500);
    fixture.trx.operations.push(Operation::Transfer(op.clone()));

    // No signatures, should fail.
    graphene_require_throw!(push_skip_dupe(&mut fixture));
    // Just parent1, should fail.
    fixture.sign(&parent1_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));
    fixture.trx_signatures.clear();
    // Just parent2, should fail.
    fixture.sign(&parent2_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));

    // Both parents, should succeed.
    fixture.sign(&parent1_key);
    push_skip_dupe(&mut fixture).unwrap();
    check_eq!(fixture.get_balance(child, AssetId::default()), old_balance - 1000);
    fixture.trx_signatures.clear();

    // Just the child key, should succeed.
    fixture.sign(&child_key);
    push_skip_dupe(&mut fixture).unwrap();
    check_eq!(fixture.get_balance(child, AssetId::default()), old_balance - 1500);
    fixture.trx_clear();

    // Creating a grandparent account; parent1 now requires the grandparent's
    // authority.
    let grandparent_key_seed = private_key("grandparent");
    let grandparent = fixture
        .create_account("grandparent", public_key(&grandparent_key_seed))
        .unwrap();
    let grandparent_key = private_key("grandparent_key");
    {
        let mut update = AccountUpdateOperation {
            account: parent1,
            active: Some(authority(1, &[by_account(grandparent, 1)])),
            ..AccountUpdateOperation::default()
        };
        update.owner = update.active.clone();
        fixture.trx.operations.push(Operation::AccountUpdate(update));
        let mut update = AccountUpdateOperation {
            account: grandparent,
            active: Some(authority(1, &[by_key(&grandparent_key, 1)])),
            ..AccountUpdateOperation::default()
        };
        update.owner = update.active.clone();
        fixture.trx.operations.push(Operation::AccountUpdate(update));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    // The old parent keys no longer work.
    fixture.trx.operations.push(Operation::Transfer(op.clone()));
    fixture.sign(&parent1_key);
    fixture.sign(&parent2_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));
    fixture.trx_signatures.clear();
    fixture.sign(&parent2_key);
    fixture.sign(&grandparent_key);

    // parent2 and grandparent, should succeed.
    push_skip_dupe(&mut fixture).unwrap();
    check_eq!(fixture.get_balance(child, AssetId::default()), old_balance - 2000);
    fixture.trx_clear();

    // Updating the grandparent's authority to the committee account.
    {
        let mut update = AccountUpdateOperation {
            account: grandparent,
            active: Some(authority(1, &[by_account(AccountId::default(), 1)])),
            ..AccountUpdateOperation::default()
        };
        update.owner = update.active.clone();
        fixture.trx.operations.push(Operation::AccountUpdate(update));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    // The committee recursion depth is exceeded.
    fixture.trx.operations.push(Operation::Transfer(op.clone()));
    fixture.sign(&parent2_key);
    fixture.sign(&grandparent_key);
    let init_key = fixture.init_account_priv_key.clone();
    fixture.sign(&init_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));
    // The child key still overrides the recursion checks.
    fixture.trx_signatures.clear();
    fixture.sign(&child_key);
    push_skip_dupe(&mut fixture).unwrap();
    check_eq!(fixture.get_balance(child, AssetId::default()), old_balance - 2500);
    fixture.trx_clear();

    // A cycle fails.
    {
        let mut update = AccountUpdateOperation {
            account: parent1,
            active: Some(authority(1, &[by_account(child, 1)])),
            ..AccountUpdateOperation::default()
        };
        update.owner = update.active.clone();
        fixture.trx.operations.push(Operation::AccountUpdate(update));
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    fixture.trx.operations.push(Operation::Transfer(op));
    fixture.sign(&parent2_key);
    graphene_require_throw!(push_skip_dupe(&mut fixture));
}

/// `authority_tests/proposed_single_account`.
#[test]
fn proposed_single_account() {
    let mut fixture = fixture_for("proposed_single_account", "authority_tests");
    pass_any_two_of_three(&mut fixture);
    // The C++ `INVOKE(test)` macro clears the pending transaction afterwards.
    fixture.trx_clear();

    let committee_key = fixture.init_account_priv_key.clone();
    let key2 = private_key("key2");
    let key3 = private_key("key3");

    let init_pub = fixture.init_account_pub_key.clone();
    let moneyman = fixture.create_account("moneyman", init_pub).unwrap();
    let nathan = fixture.get_account("nathan").unwrap();

    fixture
        .transfer(COMMITTEE_ACCOUNT, moneyman, core(1_000_000))
        .unwrap();

    // Following any_two_of_three, nathan's active authority is satisfied by
    // any two of {key1, key2, key3}.
    let transfer_op = TransferOperation {
        from: nathan,
        to: moneyman,
        amount: core(100),
        ..TransferOperation::default()
    };

    let mut pop = ProposalCreateOperation {
        fee_paying_account: moneyman,
        expiration_time: seconds_later(fixture.head_block_time(), DAY),
        ..ProposalCreateOperation::default()
    };
    pop.proposed_ops.push(OpWrapper {
        op: Operation::Transfer(transfer_op),
    });

    let nathan_start_balance = fixture.get_balance(nathan, AssetId::default());
    {
        let mut active_set = protocol::auth::compat::FlatSet::new();
        let mut owner_set = protocol::auth::compat::FlatSet::new();
        let mut other = Vec::new();
        operation_get_required_authorities(
            &Operation::ProposalCreate(pop.clone()),
            &mut active_set,
            &mut owner_set,
            &mut other,
            false,
        );
        check_eq!(active_set.len(), 1);
        check_eq!(owner_set.len(), 0);
        check_eq!(other.len(), 0);
        check_eq!(*active_set.iter().next().unwrap(), moneyman);

        active_set.clear();
        other.clear();
        operation_get_required_authorities(
            &pop.proposed_ops[0].op,
            &mut active_set,
            &mut owner_set,
            &mut other,
            false,
        );
        check_eq!(active_set.len(), 1);
        check_eq!(owner_set.len(), 0);
        check_eq!(other.len(), 0);
        check_eq!(*active_set.iter().next().unwrap(), nathan);
    }

    fixture.trx.operations.push(Operation::ProposalCreate(pop));
    fixture.set_expiration();
    let init_key = fixture.init_account_priv_key.clone();
    fixture.sign(&init_key);
    let processed = push(&mut fixture).unwrap();
    let proposal_id = first_object_id(processed);
    let proposal_id = ProposalId::from_object_id(proposal_id).unwrap();
    let prop = proposal(&fixture, proposal_id);

    check_eq!(prop.required_active_approvals.len(), 1);
    check_eq!(prop.available_active_approvals.len(), 0);
    check_eq!(prop.required_owner_approvals.len(), 0);
    check_eq!(prop.available_owner_approvals.len(), 0);
    check_eq!(*prop.required_active_approvals.iter().next().unwrap(), nathan);

    let mut pup = ProposalUpdateOperation {
        proposal: proposal_id,
        fee_paying_account: nathan,
        ..ProposalUpdateOperation::default()
    };
    // Updating the proposal to have nathan's authority.
    pup.active_approvals_to_add.insert(nathan);

    fixture.trx.operations = vec![Operation::ProposalUpdate(pup.clone())];
    fixture.sign(&committee_key);
    // The committee may not add nathan's approval.
    graphene_require_throw!(push(&mut fixture));
    pup.active_approvals_to_add.clear();
    pup.active_approvals_to_add.insert(AccountId::default());
    fixture.trx.operations = vec![Operation::ProposalUpdate(pup.clone())];
    fixture.sign(&committee_key);
    // The committee has no stake in the transaction.
    graphene_require_throw!(push(&mut fixture));

    fixture.trx_signatures.clear();
    pup.active_approvals_to_add.clear();
    pup.active_approvals_to_add.insert(nathan);

    fixture.trx.operations = vec![Operation::ProposalUpdate(pup)];
    fixture.sign(&key3);
    fixture.sign(&key2);

    check_eq!(fixture.get_balance(nathan, AssetId::default()), nathan_start_balance);
    push(&mut fixture).unwrap();
    check_eq!(
        fixture.get_balance(nathan, AssetId::default()),
        nathan_start_balance - 100
    );
}

/// `authority_tests/proposal_failure`.
#[test]
fn proposal_failure() {
    let mut fixture = fixture_for("proposal_failure", "authority_tests");
    actors!(fixture, bob, alice);

    fixture.fund(bob.id, core(1_000_000)).unwrap();
    fixture.fund(alice.id, core(1_000_000)).unwrap();

    // A proposal that will eventually fail due to lack of funds.
    let transfer = TransferOperation {
        to: alice.id,
        from: bob.id,
        amount: core(2_000_000),
        ..TransferOperation::default()
    };
    let pop = ProposalCreateOperation {
        fee_paying_account: bob.id,
        expiration_time: seconds_later(fixture.head_block_time(), DAY),
        proposed_ops: vec![OpWrapper {
            op: Operation::Transfer(transfer),
        }],
        ..ProposalCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::ProposalCreate(pop));
    fixture.trx_signatures.clear();
    fixture.sign(&bob.private_key);
    let processed = push(&mut fixture).unwrap();
    let proposal_id = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    fixture.trx_clear();
    fixture.generate_block();

    // Add the signature.
    let up_op = ProposalUpdateOperation {
        proposal: proposal_id,
        fee_paying_account: bob.id,
        active_approvals_to_add: {
            let mut set = protocol::auth::compat::FlatSet::new();
            set.insert(bob.id);
            set
        },
        ..ProposalUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::ProposalUpdate(up_op));
    fixture.sign(&bob.private_key);
    push(&mut fixture).unwrap();
    fixture.trx_clear();

    // Check the fail reason. The C++ checks that it starts with "Assert
    // Exception", the name fc gives an FC_ASSERT failure; the port reports the
    // same failure as a chain error, so the check is on its message.
    let result = proposal(&fixture, proposal_id);
    check!(!result.fail_reason.is_empty());
    check!(
        result.fail_reason.starts_with("chain exception: Insufficient Balance"),
        "unexpected fail reason: {}",
        result.fail_reason
    );
}

/// `authority_tests/committee_authority`.
#[test]
fn committee_authority() {
    let mut fixture = fixture_for("committee_authority", "authority_tests");
    let nathan_key = private_key("nathan");
    let committee_key = fixture.init_account_priv_key.clone();
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();

    fixture.generate_block();

    // Turn the review period way down.
    let global_id = fixture.db.get_global_properties().get_id().to_object_id();
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(global_id, |global| {
            global.parameters.committee_proposal_review_period = DAY;
        })
        .unwrap();
    let review_period = fixture
        .db
        .get_global_properties()
        .parameters
        .committee_proposal_review_period;

    // Transfering 100000 CORE to nathan, signed with the committee key, fails
    // because it must be part of a proposal.
    let transfer = TransferOperation {
        to: nathan,
        amount: core(100_000),
        ..TransferOperation::default()
    };
    fixture
        .trx
        .operations
        .push(Operation::Transfer(transfer.clone()));
    fixture.sign(&committee_key);
    graphene_require_throw!(push(&mut fixture));

    let mut pop = ProposalCreateOperation {
        proposed_ops: vec![OpWrapper {
            op: Operation::Transfer(transfer),
        }],
        expiration_time: seconds_later(
            fixture.head_block_time(),
            review_period.saturating_mul(2),
        ),
        fee_paying_account: nathan,
        ..ProposalCreateOperation::default()
    };
    fixture.trx.operations = vec![Operation::ProposalCreate(pop.clone())];
    fixture.trx_signatures.clear();
    fixture.sign(&nathan_key);

    // The review period is not set yet.
    require_throw!(
        push(&mut fixture),
        ChainError::Graphene(error)
            if error.code() == chain_types::exceptions::PROPOSAL_CREATE_REVIEW_PERIOD_REQUIRED
    );
    pop.review_period_seconds = Some(review_period / 2);
    fixture.trx.operations = vec![Operation::ProposalCreate(pop.clone())];
    fixture.trx_signatures.clear();
    fixture.sign(&nathan_key);
    // The review period is too short.
    require_throw!(
        push(&mut fixture),
        ChainError::Graphene(error)
            if error.code() == chain_types::exceptions::PROPOSAL_CREATE_REVIEW_PERIOD_INSUFFICIENT
    );
    pop.review_period_seconds = Some(review_period);
    fixture.trx.operations = vec![Operation::ProposalCreate(pop.clone())];
    fixture.trx_signatures.clear();
    fixture.sign(&nathan_key);
    let processed = push(&mut fixture).unwrap();
    let proposal_id = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    require!(proposal_exists(&fixture, proposal_id));

    {
        let prop = proposal(&fixture, proposal_id);
        check_eq!(prop.expiration_time, pop.expiration_time);
        check_eq!(
            prop.review_period_time,
            Some(TimePointSec::from(
                pop.expiration_time.0 - pop.review_period_seconds.unwrap()
            ))
        );
        check_eq!(prop.proposed_transaction.operations.len(), 1);
    }
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 0);
    check!(!fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));

    fixture.generate_block();
    require!(proposal_exists(&fixture, proposal_id));
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 0);

    // The proposal is not authorized to execute.
    require!(!fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));
    fixture.trx_clear();
    let mut uop = ProposalUpdateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        proposal: proposal_id,
        ..ProposalUpdateOperation::default()
    };
    uop.key_approvals_to_add.insert(public_key(&committee_key));
    fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
    fixture.sign(&committee_key);
    push(&mut fixture).unwrap();
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 0);
    check!(fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));

    fixture.trx_signatures.clear();
    let review_period_time = proposal(&fixture, proposal_id)
        .review_period_time
        .unwrap();
    fixture
        .generate_blocks_until(review_period_time, true, SKIP_ALL)
        .unwrap();
    uop.key_approvals_to_add.clear();
    uop.key_approvals_to_add.insert(public_key(&committee_key));
    *fixture.trx.operations.last_mut().unwrap() = Operation::ProposalUpdate(uop);
    fixture.sign(&committee_key);
    // The transaction is now in review.
    graphene_require_throw!(push(&mut fixture));

    let expiration = proposal(&fixture, proposal_id).expiration_time;
    fixture
        .generate_blocks_until(expiration, true, SKIP_ALL)
        .unwrap();
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 100_000);
    // The proposal is deleted.
    check_throw!(fixture.db.get::<ProposalObject>(proposal_id.to_object_id()));
}

/// `authority_tests/fired_committee_members`.
#[test]
fn fired_committee_members() {
    use chain_core::governance::CommitteeMemberObject;
    use protocol::auth::vote::VoteIdType;

    let mut fixture = fixture_for("fired_committee_members", "authority_tests");
    fixture.generate_block();
    let committee_key = fixture.init_account_priv_key.clone();
    let committee_member_key = private_key("committee_member");

    // Meet nathan. He has a little money. (The C++ `create_account(name)`
    // generates a fresh key; here it is the deterministic one of his name.)
    let nathan_key = private_key("nathan");
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();
    fixture
        .transfer(COMMITTEE_ACCOUNT, nathan, core(5000))
        .unwrap();
    fixture.generate_block();
    let mut committee_members: protocol::auth::compat::FlatSet<VoteIdType> =
        protocol::auth::compat::FlatSet::new();

    for i in 0..15 {
        let name = format!("committee-member{}", i + 1);
        let account = fixture
            .create_account(&name, public_key(&committee_member_key))
            .unwrap();
        fixture.upgrade_to_lifetime_member(account).unwrap();
        let member = fixture.create_committee_member(account).unwrap();
        committee_members.insert(
            fixture
                .db
                .get::<CommitteeMemberObject>(member.to_object_id())
                .unwrap()
                .vote_id,
        );
    }
    require_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);

    // A proposal is created to give nathan lots more money.
    let mut pop = ProposalCreateOperation::committee_proposal(
        &fixture.db.get_global_properties().parameters,
        fixture.head_block_time(),
    );
    pop.fee_paying_account = TEMP_ACCOUNT;
    pop.expiration_time = seconds_later(
        fixture.head_block_time(),
        pop.review_period_seconds.unwrap() + DAY,
    );
    pop.proposed_ops.push(OpWrapper {
        op: Operation::Transfer(TransferOperation {
            to: nathan,
            amount: core(100_000),
            ..TransferOperation::default()
        }),
    });
    fixture.trx.operations.push(Operation::ProposalCreate(pop));
    let processed = push(&mut fixture).unwrap();
    let proposal_id = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    check!(!fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));

    // A committee member approves the proposal.
    let mut uop = ProposalUpdateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        proposal: proposal_id,
        ..ProposalUpdateOperation::default()
    };
    let init_pub = fixture.init_account_pub_key.clone();
    uop.key_approvals_to_add.insert(init_pub);
    *fixture.trx.operations.last_mut().unwrap() = Operation::ProposalUpdate(uop);
    fixture.sign(&committee_key);
    push(&mut fixture).unwrap();
    check!(fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));

    // Generating blocks for 2 days.
    fixture.generate_block();
    require_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);
    fixture.generate_block();
    require_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);
    // Time passes... the proposal is now in its review period.
    let two_days_later = seconds_later(fixture.head_block_time(), 2 * DAY);
    fixture
        .generate_blocks_until(two_days_later, true, SKIP_ALL)
        .unwrap();

    let maintenance_time = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    check_lt!(
        maintenance_time.sec_since_epoch(),
        proposal(&fixture, proposal_id).expiration_time.sec_since_epoch()
    );
    // The proposal to give nathan more money is authorized.
    require!(fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));
    // No money yet.
    require_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);

    {
        // Nathan votes for a whole new slate of committee members.
        let mut op = AccountUpdateOperation {
            account: nathan,
            new_options: Some(fixture.account(nathan).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        op.new_options.as_mut().unwrap().votes = committee_members;
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.set_expiration();
        fixture.push_transaction().unwrap();
        fixture.trx.operations.clear();
    }
    // Still no money.
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);

    // Time passes... the set of active committee members gets updated.
    fixture
        .generate_blocks_until(maintenance_time, true, SKIP_ALL)
        .unwrap();
    // The proposal is no longer authorized, because the active committee
    // members changed.
    check!(!fixture.db.is_authorized_to_execute(&proposal(&fixture, proposal_id)));
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);

    // Time passes... the proposal has expired.
    let expiration = proposal(&fixture, proposal_id).expiration_time;
    fixture
        .generate_blocks_until(expiration, true, SKIP_ALL)
        .unwrap();
    check!(!proposal_exists(&fixture, proposal_id));

    // Nathan never got more money because the proposal was rejected.
    check_eq!(fixture.get_balance(nathan, AssetId::default()), 5000);
}

/// The proposal index's first object, as `*db.get_index_type<proposal_index>()
/// .indices().begin()`.
fn first_proposal(fixture: &DatabaseFixture) -> (ProposalId, ProposalObject) {
    use chain_core::proposal::ProposalIndex;
    let index = fixture.db.get_index_type::<ProposalIndex>().unwrap();
    let id = *index
        .indices()
        .by_id
        .iter()
        .next()
        .expect("a proposal exists")
        .0;
    (
        ProposalId::from_object_id(id).unwrap(),
        fixture.db.get::<ProposalObject>(id).unwrap().clone(),
    )
}

/// `authority_tests/proposal_two_accounts`.
#[test]
fn proposal_two_accounts() {
    let mut fixture = fixture_for("proposal_two_accounts", "authority_tests");
    fixture.generate_block();

    let nathan_key = private_key("nathan");
    let dan_key = private_key("dan");
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();
    let dan = fixture.create_account("dan", public_key(&dan_key)).unwrap();

    fixture
        .transfer(COMMITTEE_ACCOUNT, nathan, core(100_000))
        .unwrap();
    fixture
        .transfer(COMMITTEE_ACCOUNT, dan, core(100_000))
        .unwrap();

    {
        let mut transfer = TransferOperation {
            from: dan,
            to: nathan,
            amount: core(500),
            ..TransferOperation::default()
        };
        let mut pop = ProposalCreateOperation::default();
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer.clone()),
        });
        std::mem::swap(&mut transfer.from, &mut transfer.to);
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer),
        });
        pop.fee_paying_account = nathan;
        pop.expiration_time = seconds_later(fixture.head_block_time(), DAY);
        fixture.trx.operations.push(Operation::ProposalCreate(pop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
    }

    let (proposal_id, prop) = first_proposal(&fixture);
    check_eq!(prop.required_active_approvals.len(), 2);
    check_eq!(prop.required_owner_approvals.len(), 0);
    check!(!fixture.db.is_authorized_to_execute(&prop));

    {
        let mut uop = ProposalUpdateOperation {
            proposal: proposal_id,
            fee_paying_account: nathan,
            ..ProposalUpdateOperation::default()
        };
        uop.active_approvals_to_add.insert(nathan);
        fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();

        check!(proposal_exists(&fixture, proposal_id));
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));

        uop.active_approvals_to_add.clear();
        uop.active_approvals_to_add.insert(dan);
        fixture.trx.operations.push(Operation::ProposalUpdate(uop));
        fixture.sign(&nathan_key);
        require_throw!(push(&mut fixture));
        fixture.sign(&dan_key);
        push(&mut fixture).unwrap();

        check!(!proposal_exists(&fixture, proposal_id));
    }
}

/// `authority_tests/proposal_delete`.
#[test]
fn proposal_delete() {
    let mut fixture = fixture_for("proposal_delete", "authority_tests");
    fixture.generate_block();

    let nathan_key = private_key("nathan");
    let dan_key = private_key("dan");
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();
    let dan = fixture.create_account("dan", public_key(&dan_key)).unwrap();

    fixture
        .transfer(COMMITTEE_ACCOUNT, nathan, core(100_000))
        .unwrap();
    fixture
        .transfer(COMMITTEE_ACCOUNT, dan, core(100_000))
        .unwrap();

    {
        let mut transfer = TransferOperation {
            from: dan,
            to: nathan,
            amount: core(500),
            ..TransferOperation::default()
        };
        let mut pop = ProposalCreateOperation::default();
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer.clone()),
        });
        std::mem::swap(&mut transfer.from, &mut transfer.to);
        transfer.amount = core(6000);
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer),
        });
        pop.fee_paying_account = nathan;
        pop.expiration_time = seconds_later(fixture.head_block_time(), DAY);
        fixture.trx.operations.push(Operation::ProposalCreate(pop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
    }

    let (proposal_id, prop) = first_proposal(&fixture);
    check_eq!(prop.required_active_approvals.len(), 2);
    check_eq!(prop.required_owner_approvals.len(), 0);
    check!(!fixture.db.is_authorized_to_execute(&prop));

    {
        let mut uop = ProposalUpdateOperation {
            fee_paying_account: nathan,
            proposal: proposal_id,
            ..ProposalUpdateOperation::default()
        };
        uop.active_approvals_to_add.insert(nathan);
        fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_active_approvals.len(), 1);

        std::mem::swap(
            &mut uop.active_approvals_to_add,
            &mut uop.active_approvals_to_remove,
        );
        fixture.trx.operations.push(Operation::ProposalUpdate(uop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_active_approvals.len(), 0);
    }

    {
        let dop = ProposalDeleteOperation {
            fee_paying_account: nathan,
            proposal: proposal_id,
            ..ProposalDeleteOperation::default()
        };
        fixture.trx.operations.push(Operation::ProposalDelete(dop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        check!(!proposal_exists(&fixture, proposal_id));
        check_eq!(fixture.get_balance(nathan, AssetId::default()), 100_000);
    }
}

/// `authority_tests/proposal_owner_authority_delete`.
#[test]
fn proposal_owner_authority_delete() {
    let mut fixture = fixture_for("proposal_owner_authority_delete", "authority_tests");
    fixture.generate_block();

    let nathan_key = private_key("nathan");
    let dan_key = private_key("dan");
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();
    let dan = fixture.create_account("dan", public_key(&dan_key)).unwrap();

    fixture
        .transfer(COMMITTEE_ACCOUNT, nathan, core(100_000))
        .unwrap();
    fixture
        .transfer(COMMITTEE_ACCOUNT, dan, core(100_000))
        .unwrap();

    {
        let mut transfer = TransferOperation {
            from: dan,
            to: nathan,
            amount: core(500),
            ..TransferOperation::default()
        };
        let nathan2_key = private_key("nathan2");
        let update = AccountUpdateOperation {
            account: nathan,
            owner: Some(authority(1, &[by_key(&nathan2_key, 1)])),
            ..AccountUpdateOperation::default()
        };

        let mut pop = ProposalCreateOperation::default();
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer.clone()),
        });
        pop.proposed_ops.push(OpWrapper {
            op: Operation::AccountUpdate(update),
        });
        std::mem::swap(&mut transfer.from, &mut transfer.to);
        transfer.amount = core(6000);
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer),
        });
        pop.fee_paying_account = nathan;
        pop.expiration_time = seconds_later(fixture.head_block_time(), DAY);
        fixture.trx.operations.push(Operation::ProposalCreate(pop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
    }

    let (proposal_id, prop) = first_proposal(&fixture);
    check_eq!(prop.required_active_approvals.len(), 1);
    check_eq!(prop.required_owner_approvals.len(), 1);
    check!(!fixture.db.is_authorized_to_execute(&prop));

    {
        let mut uop = ProposalUpdateOperation {
            fee_paying_account: nathan,
            proposal: proposal_id,
            ..ProposalUpdateOperation::default()
        };
        uop.owner_approvals_to_add.insert(nathan);
        fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_owner_approvals.len(), 1);

        std::mem::swap(
            &mut uop.owner_approvals_to_add,
            &mut uop.owner_approvals_to_remove,
        );
        fixture.trx.operations.push(Operation::ProposalUpdate(uop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_owner_approvals.len(), 0);
    }

    {
        let dop = ProposalDeleteOperation {
            fee_paying_account: nathan,
            proposal: proposal_id,
            using_owner_authority: true,
            ..ProposalDeleteOperation::default()
        };
        fixture.trx.operations.push(Operation::ProposalDelete(dop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        check!(!proposal_exists(&fixture, proposal_id));
        check_eq!(fixture.get_balance(nathan, AssetId::default()), 100_000);
    }
}

/// `authority_tests/proposal_owner_authority_complete`.
#[test]
fn proposal_owner_authority_complete() {
    let mut fixture = fixture_for("proposal_owner_authority_complete", "authority_tests");
    fixture.generate_block();

    let nathan_key = private_key("nathan");
    let dan_key = private_key("dan");
    let nathan = fixture
        .create_account("nathan", public_key(&nathan_key))
        .unwrap();
    let dan = fixture.create_account("dan", public_key(&dan_key)).unwrap();

    fixture
        .transfer(COMMITTEE_ACCOUNT, nathan, core(100_000))
        .unwrap();
    fixture
        .transfer(COMMITTEE_ACCOUNT, dan, core(100_000))
        .unwrap();

    {
        let mut transfer = TransferOperation {
            from: dan,
            to: nathan,
            amount: core(500),
            ..TransferOperation::default()
        };
        let nathan2_key = private_key("nathan2");
        let update = AccountUpdateOperation {
            account: nathan,
            owner: Some(authority(1, &[by_key(&nathan2_key, 1)])),
            ..AccountUpdateOperation::default()
        };

        let mut pop = ProposalCreateOperation::default();
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer.clone()),
        });
        pop.proposed_ops.push(OpWrapper {
            op: Operation::AccountUpdate(update),
        });
        std::mem::swap(&mut transfer.from, &mut transfer.to);
        transfer.amount = core(6000);
        pop.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(transfer),
        });
        pop.fee_paying_account = nathan;
        pop.expiration_time = seconds_later(fixture.head_block_time(), DAY);
        fixture.trx.operations.push(Operation::ProposalCreate(pop));
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
    }

    let (proposal_id, prop) = first_proposal(&fixture);
    check_eq!(prop.required_active_approvals.len(), 1);
    check_eq!(prop.required_owner_approvals.len(), 1);
    check!(!fixture.db.is_authorized_to_execute(&prop));

    {
        let dan_active_key = *fixture
            .account(dan)
            .unwrap()
            .active
            .key_auths
            .keys()
            .next()
            .unwrap();
        let mut uop = ProposalUpdateOperation {
            fee_paying_account: nathan,
            proposal: proposal_id,
            ..ProposalUpdateOperation::default()
        };
        uop.key_approvals_to_add.insert(dan_active_key);
        fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
        fixture.set_expiration();
        fixture.sign(&nathan_key);
        fixture.sign(&dan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_key_approvals.len(), 1);

        std::mem::swap(
            &mut uop.key_approvals_to_add,
            &mut uop.key_approvals_to_remove,
        );
        fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
        // Survive the transaction dupe check.
        fixture.trx.expiration = seconds_later(fixture.trx.expiration, 1);
        fixture.sign(&nathan_key);
        fixture.sign(&dan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_key_approvals.len(), 0);

        std::mem::swap(
            &mut uop.key_approvals_to_add,
            &mut uop.key_approvals_to_remove,
        );
        fixture.trx.operations.push(Operation::ProposalUpdate(uop.clone()));
        // Survive the transaction dupe check.
        fixture.trx.expiration = seconds_later(fixture.trx.expiration, 1);
        fixture.sign(&nathan_key);
        fixture.sign(&dan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!fixture
            .db
            .is_authorized_to_execute(&proposal(&fixture, proposal_id)));
        check_eq!(proposal(&fixture, proposal_id).available_key_approvals.len(), 1);

        uop.key_approvals_to_add.clear();
        uop.owner_approvals_to_add.insert(nathan);
        fixture.trx.operations.push(Operation::ProposalUpdate(uop));
        // Survive the transaction dupe check.
        fixture.trx.expiration = seconds_later(fixture.trx.expiration, 1);
        fixture.sign(&nathan_key);
        push(&mut fixture).unwrap();
        fixture.trx_clear();
        check!(!proposal_exists(&fixture, proposal_id));
    }
}

/// `authority_tests/max_authority_membership`.
#[test]
fn max_authority_membership() {
    use protocol::auth::account::AccountCreateOperation;
    use protocol::types::config::DEFAULT_MAX_AUTHORITY_MEMBERSHIP;

    // The C++ `check_tx` lambda, as a nested function: try to register an
    // anonymous account whose owner and active authorities are the given ones.
    fn check_tx(
        fixture: &mut DatabaseFixture,
        sam: AccountId,
        num_keys: usize,
        owner_auth: Authority,
        active_auth: Authority,
    ) {
        let mut anon_create_op = AccountCreateOperation {
            owner: owner_auth,
            active: active_auth,
            registrar: sam,
            name: fixture.generate_anon_acct_name(),
            ..AccountCreateOperation::default()
        };
        anon_create_op.options.memo_key = fixture.account(sam).unwrap().options.memo_key;

        let mut tx = Transaction::default();
        tx.operations.push(Operation::AccountCreate(anon_create_op));
        database_fixture::set_expiration(&fixture.db, &mut tx);
        let signed = SignedTransaction::new(tx, Vec::new());

        if num_keys > DEFAULT_MAX_AUTHORITY_MEMBERSHIP as usize {
            require_throw!(
                database_fixture::push_transaction(&mut fixture.db, &signed, SKIP_ALL),
                ChainError::Graphene(error)
                    if error.code() == chain_types::exceptions::ACCOUNT_CREATE_MAX_AUTH_EXCEEDED
            );
        } else {
            database_fixture::push_transaction(&mut fixture.db, &signed, SKIP_ALL).unwrap();
        }
    }

    let mut fixture = fixture_for("max_authority_membership", "authority_tests");
    fixture.generate_block();

    let global_id = fixture.db.get_global_properties().get_id().to_object_id();
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(global_id, |global| {
            global.parameters.committee_proposal_review_period = 60 * 60;
        })
        .unwrap();

    let sam_key = private_key("sam");
    let sam = fixture
        .create_account("sam", public_key(&sam_key))
        .unwrap();
    fixture.upgrade_to_lifetime_member(sam).unwrap();

    fixture
        .transfer(COMMITTEE_ACCOUNT, sam, core(100_000))
        .unwrap();

    // Sam creates some keys.
    let keys_to_create = 2 * DEFAULT_MAX_AUTHORITY_MEMBERSHIP as usize;
    let mut private_keys = Vec::with_capacity(keys_to_create);
    for i in 0..keys_to_create {
        let seed = format!("this_is_a_key_{i}");
        private_keys.push(private_key(&seed));
    }
    let mut tx = Transaction::default();
    database_fixture::set_expiration(&fixture.db, &mut tx);

    let key_ids: Vec<PublicKey> = private_keys.iter().map(public_key).collect();

    // Register accounts with n keys, 0 < n < 20.
    for num_keys in 1..=keys_to_create {
        let mut test_authority = Authority::with_threshold(num_keys as u32);
        for key in key_ids.iter().take(num_keys) {
            test_authority.key_auths.set(*key, 1);
        }

        let sam_owner = fixture.account(sam).unwrap().owner.clone();
        let sam_active = fixture.account(sam).unwrap().active.clone();
        check_tx(
            &mut fixture,
            sam,
            num_keys,
            sam_owner,
            test_authority.clone(),
        );
        check_tx(
            &mut fixture,
            sam,
            num_keys,
            test_authority.clone(),
            sam_active,
        );
        check_tx(&mut fixture, sam, num_keys, test_authority.clone(), test_authority);
    }
}

/// `authority_tests/bogus_signature`.
#[test]
fn bogus_signature() {
    let mut fixture = fixture_for("bogus_signature", "authority_tests");
    let alice_key = private_key("alice");
    let bob_key = private_key("bob");
    let charlie_key = private_key("charlie");

    let alice = fixture
        .create_account("alice", public_key(&alice_key))
        .unwrap();
    let bob = fixture.create_account("bob", public_key(&bob_key)).unwrap();
    let _charlie = fixture
        .create_account("charlie", public_key(&charlie_key))
        .unwrap();

    let skip = Database::SKIP_TRANSACTION_DUPE_CHECK;

    // Send from the committee -> Alice, signed by the committee (the fixture's
    // `transfer`).
    fixture
        .transfer(COMMITTEE_ACCOUNT, alice, core(100_000))
        .unwrap();

    let mut xfer_op = TransferOperation {
        from: alice,
        to: bob,
        amount: core(5000),
        ..TransferOperation::default()
    };
    xfer_op.fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_operation(&Operation::Transfer(xfer_op.clone()))
        .unwrap();

    fixture.trx_clear();
    fixture.trx.operations.push(Operation::Transfer(xfer_op.clone()));

    // Transfer signed by alice.
    fixture.sign(&alice_key);

    let mut active_set = protocol::auth::compat::FlatSet::new();
    let mut owner_set = protocol::auth::compat::FlatSet::new();
    let mut others = Vec::new();
    fixture.trx.get_required_authorities(
        &mut active_set,
        &mut owner_set,
        &mut others,
        false,
    );

    fixture.push_transaction_with(skip).unwrap();

    fixture.trx.operations.push(Operation::Transfer(xfer_op));
    // Alice's signature is now invalid.
    require_throw!(fixture.push_transaction_with(skip));
    // Re-sign, now OK (the signature is replaced).
    fixture.trx_signatures.clear();
    fixture.sign(&alice_key);
    fixture.push_transaction_with(skip).unwrap();

    fixture.trx_signatures.clear();
    fixture.trx.operations.pop();
    fixture.sign(&alice_key);
    fixture.sign(&charlie_key);
    // Signed by the third party Charlie (an irrelevant key, not in the
    // authority).
    require_throw!(
        fixture.push_transaction_with(skip),
        error if is_protocol_error(&error, ProtocolExceptionKind::TxIrrelevantSig)
    );
}

/// Whether a chain error is the given protocol exception (by its C++ code).
fn is_protocol_error(error: &ChainError, kind: ProtocolExceptionKind) -> bool {
    error.code() == kind.code()
}

/// `authority_tests/voting_account`.
#[test]
fn voting_account() {
    use chain_core::governance::CommitteeMemberObject;
    use protocol::types::config::DEFAULT_BLOCK_INTERVAL;

    let mut fixture = fixture_for("voting_account", "authority_tests");
    actors!(fixture, nathan, vikram);
    fixture.upgrade_to_lifetime_member(nathan.id).unwrap();
    fixture.upgrade_to_lifetime_member(vikram.id).unwrap();
    let nathan_committee_member = fixture.create_committee_member(nathan.id).unwrap();
    let vikram_committee_member = fixture.create_committee_member(vikram.id).unwrap();

    fixture.generate_block();

    fixture
        .transfer(COMMITTEE_ACCOUNT, nathan.id, core(1_000_000))
        .unwrap();
    fixture
        .transfer(COMMITTEE_ACCOUNT, vikram.id, core(100))
        .unwrap();

    {
        let mut op = AccountUpdateOperation {
            account: nathan.id,
            new_options: Some(fixture.account(nathan.id).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        let options = op.new_options.as_mut().unwrap();
        options.voting_account = vikram.id;
        options.votes.clear();
        options.votes.insert(
            fixture
                .db
                .get::<CommitteeMemberObject>(nathan_committee_member.to_object_id())
                .unwrap()
                .vote_id,
        );
        options.num_committee = 1;
        fixture.trx.operations.push(Operation::AccountUpdate(op));
        fixture.sign(&nathan.private_key);
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }
    {
        let mut op = AccountUpdateOperation {
            account: vikram.id,
            new_options: Some(fixture.account(vikram.id).unwrap().options.clone()),
            ..AccountUpdateOperation::default()
        };
        let options = op.new_options.as_mut().unwrap();
        options.votes.insert(
            fixture
                .db
                .get::<CommitteeMemberObject>(vikram_committee_member.to_object_id())
                .unwrap()
                .vote_id,
        );
        options.num_committee = 11;
        fixture.trx.operations.push(Operation::AccountUpdate(op.clone()));
        fixture.sign(&vikram.private_key);
        // Fails because num_committee is larger than the cardinality of the
        // committee members being voted for.
        graphene_require_throw!(fixture.push_transaction());
        op.new_options.as_mut().unwrap().num_committee = 3;
        fixture.trx.operations = vec![Operation::AccountUpdate(op)];
        fixture.trx_signatures.clear();
        fixture.sign(&vikram.private_key);
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    }

    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(
            TimePointSec::from(next_maintenance.0 + DEFAULT_BLOCK_INTERVAL),
            true,
            SKIP_ALL,
        )
        .unwrap();
    let active = fixture
        .db
        .get_global_properties()
        .active_committee_members
        .clone();
    check!(!active.contains(&nathan_committee_member));
    check!(active.contains(&vikram_committee_member));
}

// -- authority-check helpers shared by the transaction tests --------------

/// `set_auth(aid, active, owner)` of the C++ tests: push an account update
/// with the signature check skipped.
fn set_auth(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    active: Authority,
    owner: Authority,
) {
    let mut tx = Transaction::default();
    tx.operations.push(Operation::AccountUpdate(AccountUpdateOperation {
        account,
        active: Some(active),
        owner: Some(owner),
        ..AccountUpdateOperation::default()
    }));
    database_fixture::set_expiration(&fixture.db, &mut tx);
    let signed = SignedTransaction::new(tx, Vec::new());
    database_fixture::push_transaction(
        &mut fixture.db,
        &signed,
        Database::SKIP_TRANSACTION_SIGNATURES,
    )
    .unwrap();
}

/// `tx.get_required_signatures(chain_id, available, get_active, get_owner,
/// allow_non_immediate_owner, false)` over the database's accounts.
fn required_signatures(
    fixture: &DatabaseFixture,
    tx: &Transaction,
    available_keys: &[PublicKey],
    allow_non_immediate_owner: bool,
) -> BTreeSet<PublicKey> {
    let signed = SignedTransaction::new(tx.clone(), Vec::new());
    let available: protocol::auth::compat::FlatSet<PublicKey> =
        available_keys.iter().copied().collect();
    let chain_id = *fixture.db.get_chain_id();
    let get_active = |id: AccountId| {
        fixture
            .db
            .get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.active.clone())
    };
    let get_owner = |id: AccountId| {
        fixture
            .db
            .get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.owner.clone())
    };
    signed
        .get_required_signatures(
            &chain_id,
            &available,
            &get_active,
            &get_owner,
            allow_non_immediate_owner,
            false,
            protocol::types::config::MAX_SIG_CHECK_DEPTH,
        )
        .unwrap()
}

/// The C++ `chk` of `get_required_signatures_test` and `nonminimal_sig_test`:
/// both values of `allow_non_immediate_owner` give `expected`.
fn chk_required_signatures(
    fixture: &DatabaseFixture,
    tx: &Transaction,
    available_keys: &[PublicKey],
    expected: &[PublicKey],
) -> bool {
    let expected: BTreeSet<PublicKey> = expected.iter().copied().collect();
    required_signatures(fixture, tx, available_keys, false) == expected
        && required_signatures(fixture, tx, available_keys, true) == expected
}

/// The C++ `chk` of `parent_owner_test`: one value of
/// `allow_non_immediate_owner`.
fn chk_parent_owner(
    fixture: &DatabaseFixture,
    tx: &Transaction,
    after_hf_584: bool,
    available_keys: &[PublicKey],
    expected: &[PublicKey],
) -> bool {
    let expected: BTreeSet<PublicKey> = expected.iter().copied().collect();
    required_signatures(fixture, tx, available_keys, after_hf_584) == expected
}

/// `tx.minimize_required_signatures(chain_id, available, get_active,
/// get_owner, get_custom, allow_non_immediate_owner, false)`.
fn minimized_signatures(
    fixture: &DatabaseFixture,
    tx: &Transaction,
    available_keys: &[PublicKey],
    allow_non_immediate_owner: bool,
) -> BTreeSet<PublicKey> {
    let signed = SignedTransaction::new(tx.clone(), Vec::new());
    let available: protocol::auth::compat::FlatSet<PublicKey> =
        available_keys.iter().copied().collect();
    let chain_id = *fixture.db.get_chain_id();
    let get_active = |id: AccountId| {
        fixture
            .db
            .get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.active.clone())
    };
    let get_owner = |id: AccountId| {
        fixture
            .db
            .get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.owner.clone())
    };
    let get_custom = |id: AccountId, op: &Operation| {
        fixture
            .db
            .get_viable_custom_authorities(id, op, None)
            .unwrap_or_default()
    };
    signed
        .minimize_required_signatures(
            &chain_id,
            &available,
            &get_active,
            &get_owner,
            &get_custom,
            allow_non_immediate_owner,
            false,
            protocol::types::config::MAX_SIG_CHECK_DEPTH,
        )
        .unwrap()
}

/// `tx.verify_authority(chain_id, get_active, get_owner, get_custom,
/// allow_non_immediate_owner, false)`.
fn verify_tx(
    fixture: &DatabaseFixture,
    tx: &SignedTransaction,
    allow_non_immediate_owner: bool,
) -> Result<(), fc_base::exception::Exception> {
    let chain_id = *fixture.db.get_chain_id();
    let get_active = |id: AccountId| {
        fixture
            .db
            .get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.active.clone())
    };
    let get_owner = |id: AccountId| {
        fixture
            .db
            .get::<chain_core::account::AccountObject>(id.to_object_id())
            .ok()
            .map(|account| account.owner.clone())
    };
    let get_custom = |id: AccountId, op: &Operation| {
        fixture
            .db
            .get_viable_custom_authorities(id, op, None)
            .unwrap_or_default()
    };
    tx.verify_authority(
        &chain_id,
        &get_active,
        &get_owner,
        &get_custom,
        allow_non_immediate_owner,
        false,
        protocol::types::config::MAX_SIG_CHECK_DEPTH,
    )
}

/// The transfer operation inside a one-operation transaction.
fn transfer_op_mut(tx: &mut Transaction) -> &mut TransferOperation {
    match tx.operations.last_mut().expect("an operation") {
        Operation::Transfer(op) => op,
        other => panic!("unexpected operation {other:?}"),
    }
}

/// `authority_tests/get_required_signatures_test`.
#[test]
fn get_required_signatures_test() {
    let mut fixture = fixture_for("get_required_signatures_test", "authority_tests");
    actors!(
        fixture, alice, bob, cindy, dan, edy, mega, nova, odle, poxx, well, xylo, yaya, zyzz
    );

    set_auth(
        &mut fixture,
        well.id,
        authority(60, &[by_account(alice.id, 50), by_account(bob.id, 50)]),
        authority(60, &[by_account(alice.id, 50), by_account(bob.id, 50)]),
    );
    set_auth(
        &mut fixture,
        xylo.id,
        authority(40, &[by_account(alice.id, 30), by_account(cindy.id, 50)]),
        authority(40, &[by_account(alice.id, 30), by_account(cindy.id, 50)]),
    );
    set_auth(
        &mut fixture,
        yaya.id,
        authority(
            20,
            &[
                by_account(bob.id, 10),
                by_account(dan.id, 10),
                by_account(edy.id, 10),
            ],
        ),
        authority(
            20,
            &[
                by_account(bob.id, 10),
                by_account(dan.id, 10),
                by_account(edy.id, 10),
            ],
        ),
    );
    set_auth(
        &mut fixture,
        zyzz.id,
        authority(40, &[by_account(dan.id, 50)]),
        authority(40, &[by_account(dan.id, 50)]),
    );

    set_auth(
        &mut fixture,
        mega.id,
        authority(40, &[by_account(well.id, 30), by_account(yaya.id, 30)]),
        authority(40, &[by_account(well.id, 30), by_account(yaya.id, 30)]),
    );
    set_auth(
        &mut fixture,
        nova.id,
        authority(20, &[by_account(alice.id, 10), by_account(well.id, 10)]),
        authority(20, &[by_account(alice.id, 10), by_account(well.id, 10)]),
    );
    set_auth(
        &mut fixture,
        odle.id,
        authority(
            20,
            &[
                by_account(dan.id, 10),
                by_account(yaya.id, 10),
                by_account(zyzz.id, 10),
            ],
        ),
        authority(
            20,
            &[
                by_account(dan.id, 10),
                by_account(yaya.id, 10),
                by_account(zyzz.id, 10),
            ],
        ),
    );
    set_auth(
        &mut fixture,
        poxx.id,
        authority(
            40,
            &[
                by_account(well.id, 10),
                by_account(xylo.id, 10),
                by_account(yaya.id, 20),
                by_account(zyzz.id, 20),
            ],
        ),
        authority(
            40,
            &[
                by_account(well.id, 10),
                by_account(xylo.id, 10),
                by_account(yaya.id, 20),
                by_account(zyzz.id, 20),
            ],
        ),
    );

    let mut tx = Transaction::default();
    let all_keys = [
        alice.public_key,
        bob.public_key,
        cindy.public_key,
        dan.public_key,
        edy.public_key,
    ];

    tx.operations.push(Operation::Transfer(TransferOperation::default()));
    {
        let op = transfer_op_mut(&mut tx);
        op.to = edy.id;
        op.amount = core(1);
    }

    let check_from = |tx: &mut Transaction, from: AccountId, expected: &[PublicKey]| {
        transfer_op_mut(tx).from = from;
        check!(
            chk_required_signatures(&fixture, tx, &all_keys, expected),
            "required signatures differ for {from}"
        );
    };
    check_from(&mut tx, alice.id, &[alice.public_key]);
    check_from(&mut tx, bob.id, &[bob.public_key]);
    check_from(&mut tx, well.id, &[alice.public_key, bob.public_key]);
    check_from(&mut tx, xylo.id, &[alice.public_key, cindy.public_key]);
    check_from(&mut tx, yaya.id, &[bob.public_key, dan.public_key]);
    check_from(&mut tx, zyzz.id, &[dan.public_key]);
    check_from(&mut tx, mega.id, &[alice.public_key, bob.public_key, dan.public_key]);
    check_from(&mut tx, nova.id, &[alice.public_key, bob.public_key]);
    check_from(&mut tx, odle.id, &[bob.public_key, dan.public_key]);
    check_from(
        &mut tx,
        poxx.id,
        &[
            alice.public_key,
            bob.public_key,
            cindy.public_key,
            dan.public_key,
        ],
    );
}

/// `authority_tests/nonminimal_sig_test`.
#[test]
fn nonminimal_sig_test() {
    let mut fixture = fixture_for("nonminimal_sig_test", "authority_tests");
    actors!(fixture, alice, bob, roco, styx, thud);

    set_auth(
        &mut fixture,
        roco.id,
        authority(2, &[by_account(styx.id, 1), by_account(thud.id, 2)]),
        authority(2, &[by_account(styx.id, 1), by_account(thud.id, 2)]),
    );
    set_auth(
        &mut fixture,
        styx.id,
        authority(2, &[by_account(alice.id, 1), by_account(bob.id, 1)]),
        authority(2, &[by_account(alice.id, 1), by_account(bob.id, 1)]),
    );
    set_auth(
        &mut fixture,
        thud.id,
        authority(1, &[by_account(alice.id, 1)]),
        authority(1, &[by_account(alice.id, 1)]),
    );

    let mut tx = Transaction::default();
    tx.operations.push(Operation::Transfer(TransferOperation {
        from: roco.id,
        to: bob.id,
        amount: core(1),
        ..TransferOperation::default()
    }));

    let available = [alice.public_key, bob.public_key];
    check!(chk_required_signatures(
        &fixture,
        &tx,
        &available,
        &[alice.public_key, bob.public_key]
    ));
    let expected_min = {
        let mut set = BTreeSet::new();
        set.insert(alice.public_key);
        set
    };
    check_eq!(
        minimized_signatures(&fixture, &tx, &available, false),
        expected_min
    );
    check_eq!(
        minimized_signatures(&fixture, &tx, &available, true),
        expected_min
    );

    let mut signed = SignedTransaction::new(tx.clone(), Vec::new());
    let chain_id = *fixture.db.get_chain_id();
    graphene_require_throw!(verify_tx(&fixture, &signed, false));
    graphene_require_throw!(verify_tx(&fixture, &signed, true));
    sign_tx(&mut signed, &alice.private_key, &chain_id);
    verify_tx(&fixture, &signed, false).unwrap();
    verify_tx(&fixture, &signed, true).unwrap();
}

/// `authority_tests/parent_owner_test`, reproducing issues 584 and 580.
#[test]
fn parent_owner_test() {
    let mut fixture = fixture_for("parent_owner_test", "authority_tests");
    actors!(fixture, alice, bob, cindy, daisy, edwin, frank, gavin);

    fixture
        .transfer(COMMITTEE_ACCOUNT, bob.id, core(100_000))
        .unwrap();

    let alice_active_key = private_key("alice_active");
    let alice_owner_key = private_key("alice_owner");
    let bob_active_key = private_key("bob_active");
    let bob_owner_key = private_key("bob_owner");
    let cindy_active_key = private_key("cindy_active");
    let cindy_owner_key = private_key("cindy_owner");
    let daisy_active_key = private_key("daisy_active");
    let daisy_owner_key = private_key("daisy_owner");
    let edwin_active_key = private_key("edwin_active");
    let edwin_owner_key = private_key("edwin_owner");
    let frank_active_key = private_key("frank_active");
    let frank_owner_key = private_key("frank_owner");
    let gavin_active_key = private_key("gavin_active");
    let gavin_owner_key = private_key("gavin_owner");

    let bob_active_pub = public_key(&bob_active_key);
    let bob_owner_pub = public_key(&bob_owner_key);
    let cindy_active_pub = public_key(&cindy_active_key);
    let cindy_owner_pub = public_key(&cindy_owner_key);
    let daisy_active_pub = public_key(&daisy_active_key);
    let daisy_owner_pub = public_key(&daisy_owner_key);
    let edwin_active_pub = public_key(&edwin_active_key);
    let edwin_owner_pub = public_key(&edwin_owner_key);
    let frank_active_pub = public_key(&frank_active_key);
    let frank_owner_pub = public_key(&frank_owner_key);
    let gavin_active_pub = public_key(&gavin_active_key);
    let gavin_owner_pub = public_key(&gavin_owner_key);
    let alice_active_pub = public_key(&alice_active_key);
    let alice_owner_pub = public_key(&alice_owner_key);

    set_auth(
        &mut fixture,
        alice.id,
        authority(1, &[by_key(&alice_active_key, 1), by_account(daisy.id, 1)]),
        authority(1, &[by_key(&alice_owner_key, 1), by_account(cindy.id, 1)]),
    );
    set_auth(
        &mut fixture,
        bob.id,
        authority(1, &[by_key(&bob_active_key, 1), by_account(alice.id, 1)]),
        authority(1, &[by_key(&bob_owner_key, 1), by_account(edwin.id, 1)]),
    );
    set_auth(
        &mut fixture,
        cindy.id,
        authority(1, &[by_key(&cindy_active_key, 1)]),
        authority(1, &[by_key(&cindy_owner_key, 1)]),
    );
    set_auth(
        &mut fixture,
        daisy.id,
        authority(1, &[by_key(&daisy_active_key, 1)]),
        authority(1, &[by_key(&daisy_owner_key, 1)]),
    );
    set_auth(
        &mut fixture,
        edwin.id,
        authority(1, &[by_key(&edwin_active_key, 1), by_account(gavin.id, 1)]),
        authority(1, &[by_key(&edwin_owner_key, 1), by_account(frank.id, 1)]),
    );
    set_auth(
        &mut fixture,
        frank.id,
        authority(1, &[by_key(&frank_active_key, 1)]),
        authority(1, &[by_key(&frank_owner_key, 1)]),
    );
    set_auth(
        &mut fixture,
        gavin.id,
        authority(1, &[by_key(&gavin_active_key, 1)]),
        authority(1, &[by_key(&gavin_owner_key, 1)]),
    );

    fixture.generate_block();

    let mut tx = SignedTransaction::new(
        Transaction {
            operations: vec![Operation::Transfer(TransferOperation {
                from: bob.id,
                to: alice.id,
                amount: core(1),
                ..TransferOperation::default()
            })],
            ..Transaction::default()
        },
        Vec::new(),
    );
    database_fixture::set_expiration(&fixture.db, &mut tx.transaction);
    let chain_id = *fixture.db.get_chain_id();

    // Issue 584: whether a non-immediate owner may authorize.
    // Not allowed:
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[alice_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[alice_active_pub], &[alice_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[alice_active_pub, alice_owner_pub], &[alice_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[bob_owner_pub], &[bob_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[bob_active_pub], &[bob_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[bob_active_pub, bob_owner_pub], &[bob_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[cindy_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[cindy_active_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[cindy_active_pub, cindy_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[daisy_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[daisy_active_pub], &[daisy_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[daisy_active_pub, daisy_owner_pub], &[daisy_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[edwin_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[edwin_active_pub], &[edwin_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[edwin_active_pub, edwin_owner_pub], &[edwin_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[frank_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[frank_active_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[frank_active_pub, frank_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[gavin_owner_pub], &[]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[gavin_active_pub], &[gavin_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, false, &[gavin_active_pub, gavin_owner_pub], &[gavin_active_pub]));

    // Allowed:
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[alice_owner_pub], &[alice_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[alice_active_pub], &[alice_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[alice_active_pub, alice_owner_pub], &[alice_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[bob_owner_pub], &[bob_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[bob_active_pub], &[bob_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[bob_active_pub, bob_owner_pub], &[bob_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[cindy_owner_pub], &[cindy_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[cindy_active_pub], &[cindy_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[cindy_active_pub, cindy_owner_pub], &[cindy_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[daisy_owner_pub], &[daisy_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[daisy_active_pub], &[daisy_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[daisy_active_pub, daisy_owner_pub], &[daisy_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[edwin_owner_pub], &[edwin_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[edwin_active_pub], &[edwin_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[edwin_active_pub, edwin_owner_pub], &[edwin_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[frank_owner_pub], &[frank_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[frank_active_pub], &[frank_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[frank_active_pub, frank_owner_pub], &[frank_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[gavin_owner_pub], &[gavin_owner_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[gavin_active_pub], &[gavin_active_pub]));
    check!(chk_parent_owner(&fixture, &tx.transaction, true, &[gavin_active_pub, gavin_owner_pub], &[gavin_active_pub]));

    // Before the hard fork, an owner key only works when it is immediate.
    macro_rules! signing_case {
        ($key:expr, $throws:expr) => {{
            sign_tx(&mut tx, &$key, &chain_id);
            if $throws {
                graphene_require_throw!(verify_tx(&fixture, &tx, false));
                graphene_require_throw!(database_fixture::push_transaction(
                    &mut fixture.db,
                    &tx,
                    Database::SKIP_TRANSACTION_DUPE_CHECK
                ));
                verify_tx(&fixture, &tx, true).unwrap();
            } else {
                verify_tx(&fixture, &tx, false).unwrap();
                database_fixture::push_transaction(
                    &mut fixture.db,
                    &tx,
                    Database::SKIP_TRANSACTION_DUPE_CHECK,
                )
                .unwrap();
                verify_tx(&fixture, &tx, true).unwrap();
            }
            tx.clear_signatures();
        }};
    }

    signing_case!(alice_owner_key, true);
    signing_case!(alice_active_key, false);
    signing_case!(bob_owner_key, false);
    signing_case!(bob_active_key, false);
    signing_case!(cindy_owner_key, true);
    signing_case!(cindy_active_key, true);
    signing_case!(daisy_owner_key, true);
    signing_case!(daisy_active_key, false);
    signing_case!(edwin_owner_key, true);
    signing_case!(edwin_active_key, false);
    signing_case!(frank_owner_key, true);
    signing_case!(frank_active_key, true);
    signing_case!(gavin_owner_key, true);
    signing_case!(gavin_active_key, false);

    // Proposal tests.
    fn new_proposal(
        fixture: &mut DatabaseFixture,
        op: &TransferOperation,
        fee_payer: AccountId,
        key: &PrivateKey,
    ) -> ProposalId {
        let mut ptx = Transaction::default();
        let pop = ProposalCreateOperation {
            proposed_ops: vec![OpWrapper {
                op: Operation::Transfer(op.clone()),
            }],
            fee_paying_account: fee_payer,
            expiration_time: seconds_later(fixture.head_block_time(), DAY),
            ..ProposalCreateOperation::default()
        };
        ptx.operations.push(Operation::ProposalCreate(pop));
        database_fixture::set_expiration(&fixture.db, &mut ptx);
        let mut signed = SignedTransaction::new(ptx, Vec::new());
        let chain_id = *fixture.db.get_chain_id();
        sign_tx(&mut signed, key, &chain_id);
        let processed = database_fixture::push_transaction(
            &mut fixture.db,
            &signed,
            Database::SKIP_TRANSACTION_DUPE_CHECK,
        )
        .unwrap();
        ProposalId::from_object_id(first_object_id(processed)).unwrap()
    }

    fn approve_proposal(
        fixture: &mut DatabaseFixture,
        proposal: ProposalId,
        account: AccountId,
        approve_with_owner: bool,
        key: &PrivateKey,
    ) {
        let mut ptx = Transaction::default();
        let mut pup = ProposalUpdateOperation {
            fee_paying_account: account,
            proposal,
            ..ProposalUpdateOperation::default()
        };
        if approve_with_owner {
            pup.owner_approvals_to_add.insert(account);
        } else {
            pup.active_approvals_to_add.insert(account);
        }
        ptx.operations.push(Operation::ProposalUpdate(pup));
        database_fixture::set_expiration(&fixture.db, &mut ptx);
        let mut signed = SignedTransaction::new(ptx, Vec::new());
        let chain_id = *fixture.db.get_chain_id();
        sign_tx(&mut signed, key, &chain_id);
        database_fixture::push_transaction(
            &mut fixture.db,
            &signed,
            Database::SKIP_TRANSACTION_DUPE_CHECK,
        )
        .unwrap();
    }

    let op = match &tx.transaction.operations[0] {
        Operation::Transfer(op) => op.clone(),
        other => panic!("unexpected operation {other:?}"),
    };

    let mut pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, alice.id, true, &alice_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, alice.id, false, &alice_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, bob.id, true, &bob_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, bob.id, false, &bob_active_key);
    check!(!proposal_exists(&fixture, pid));

    // Cindy's approval doesn't work.
    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, cindy.id, true, &cindy_owner_key);
    check!(proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, cindy.id, false, &cindy_active_key);
    check!(proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, daisy.id, true, &daisy_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, daisy.id, false, &daisy_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, edwin.id, true, &edwin_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, edwin.id, false, &edwin_active_key);
    check!(!proposal_exists(&fixture, pid));

    // Frank's approval doesn't work.
    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, frank.id, true, &frank_owner_key);
    check!(proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, frank.id, false, &frank_active_key);
    check!(proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, gavin.id, true, &gavin_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, gavin.id, false, &gavin_active_key);
    check!(!proposal_exists(&fixture, pid));

    fixture.generate_block_with(
        Database::SKIP_TRANSACTION_DUPE_CHECK,
        &keys::null_private_key(),
        0,
    );

    // Pass the hard fork time.
    fixture
        .generate_blocks_until(
            hardfork_core_584_time(),
            true,
            Database::SKIP_TRANSACTION_DUPE_CHECK,
        )
        .unwrap();
    database_fixture::set_expiration(&fixture.db, &mut tx.transaction);

    // Signing tests: every key works after the hard fork.
    for key in [
        &alice_owner_key,
        &alice_active_key,
        &bob_owner_key,
        &bob_active_key,
        &cindy_owner_key,
        &cindy_active_key,
        &daisy_owner_key,
        &daisy_active_key,
        &edwin_owner_key,
        &edwin_active_key,
        &frank_owner_key,
        &frank_active_key,
        &gavin_owner_key,
        &gavin_active_key,
    ] {
        sign_tx(&mut tx, key, &chain_id);
        database_fixture::push_transaction(
            &mut fixture.db,
            &tx,
            Database::SKIP_TRANSACTION_DUPE_CHECK,
        )
        .unwrap();
        tx.clear_signatures();
    }

    // Proposal tests after the hard fork: every approval works.
    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, alice.id, true, &alice_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, alice.id, false, &alice_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, bob.id, true, &bob_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, bob.id, false, &bob_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, cindy.id, true, &cindy_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, cindy.id, false, &cindy_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, daisy.id, true, &daisy_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, daisy.id, false, &daisy_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, edwin.id, true, &edwin_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, edwin.id, false, &edwin_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, frank.id, true, &frank_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, frank.id, false, &frank_active_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, gavin.id, true, &gavin_owner_key);
    check!(!proposal_exists(&fixture, pid));

    pid = new_proposal(&mut fixture, &op, bob.id, &bob_active_key);
    approve_proposal(&mut fixture, pid, gavin.id, false, &gavin_active_key);
    check!(!proposal_exists(&fixture, pid));

    fixture.generate_block_with(
        Database::SKIP_TRANSACTION_DUPE_CHECK,
        &keys::null_private_key(),
        0,
    );
}

/// `authority_tests/custom_operation_required_auths_before_fork`.
#[test]
fn custom_operation_required_auths_before_fork() {
    use protocol::core::proposal::{ProposalCreateFeeParams, ProposalUpdateFeeParams};
    use protocol::ops::transfer::{CustomFeeParams, CustomOperation};

    let mut fixture = fixture_for("custom_operation_required_auths_before_fork", "authority_tests");
    actors!(fixture, alice, bob);
    fixture.fund(alice.id, core(10_000_000)).unwrap();
    fixture.enable_fees().unwrap();

    // The custom required auths are ignored only before the hard fork.
    require!(fixture.head_block_time() < hardfork_core_210_time());

    let schedule = fixture.db.current_fee_schedule().clone();
    let mut op = CustomOperation {
        payer: alice.id,
        ..CustomOperation::default()
    };
    op.required_auths.insert(bob.id);
    let fee = op
        .calculate_fee(schedule.get::<CustomFeeParams>().unwrap())
        .unwrap();
    op.fee = Asset::new(fee.get(), AssetId::default());

    let mut trx = Transaction::default();
    trx.operations.push(Operation::Custom(op.clone()));
    trx.set_expiration(TimePointSec::from(fixture.head_block_time().0 + 30));
    let mut signed = SignedTransaction::new(trx.clone(), Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    // The op requires bob's authorization, but only alice signed. Before the
    // fork this works anyway.
    database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING).unwrap();

    // The same thing, but with a proposal.
    let mut pcop = ProposalCreateOperation {
        fee_paying_account: alice.id,
        proposed_ops: vec![OpWrapper {
            op: Operation::Custom(op.clone()),
        }],
        expiration_time: TimePointSec::from(fixture.head_block_time().0 + 10),
        ..ProposalCreateOperation::default()
    };
    let fee = pcop
        .calculate_fee(schedule.get::<ProposalCreateFeeParams>().unwrap())
        .unwrap();
    pcop.fee = Asset::new(fee.get(), AssetId::default());
    trx.operations = vec![Operation::ProposalCreate(pcop)];
    let mut signed = SignedTransaction::new(trx.clone(), Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    let processed =
        database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING)
            .unwrap();
    let pid = ProposalId::from_object_id(first_object_id(processed)).unwrap();

    // Bob is not listed as a required approver.
    require_eq!(
        proposal(&fixture, pid)
            .required_active_approvals
            .iter()
            .filter(|id| **id == bob.id)
            .count(),
        0
    );

    // Add alice's approval.
    let mut puop = ProposalUpdateOperation {
        fee_paying_account: alice.id,
        proposal: pid,
        ..ProposalUpdateOperation::default()
    };
    puop.active_approvals_to_add.insert(alice.id);
    let fee = puop
        .calculate_fee(schedule.get::<ProposalUpdateFeeParams>().unwrap())
        .unwrap();
    puop.fee = Asset::new(fee.get(), AssetId::default());
    trx.operations = vec![Operation::ProposalUpdate(puop)];
    let mut signed = SignedTransaction::new(trx, Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING).unwrap();

    // The proposal processed and left the database.
    require!(!proposal_exists(&fixture, pid));
}

/// `authority_tests/custom_operation_required_auths_after_fork`.
#[test]
fn custom_operation_required_auths_after_fork() {
    use protocol::core::proposal::{ProposalCreateFeeParams, ProposalUpdateFeeParams};
    use protocol::ops::transfer::{CustomFeeParams, CustomOperation};

    let mut fixture = fixture_for("custom_operation_required_auths_after_fork", "authority_tests");
    actors!(fixture, alice, bob);
    fixture.fund(alice.id, core(10_000_000)).unwrap();

    if fixture.head_block_time() < hardfork_core_210_time() {
        let target = seconds_later(hardfork_core_210_time(), 10);
        fixture
            .generate_blocks_until(target, true, SKIP_ALL)
            .unwrap();
    }

    fixture.enable_fees().unwrap();

    let schedule = fixture.db.current_fee_schedule().clone();
    let mut op = CustomOperation {
        payer: alice.id,
        ..CustomOperation::default()
    };
    op.required_auths.insert(bob.id);
    let fee = op
        .calculate_fee(schedule.get::<CustomFeeParams>().unwrap())
        .unwrap();
    op.fee = Asset::new(fee.get(), AssetId::default());

    let mut trx = Transaction::default();
    trx.operations.push(Operation::Custom(op.clone()));
    trx.set_expiration(TimePointSec::from(fixture.head_block_time().0 + 30));
    let mut signed = SignedTransaction::new(trx.clone(), Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    // The op requires bob's authorization, but only alice signed: throws.
    require_throw!(
        database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING),
        error if is_protocol_error(&error, ProtocolExceptionKind::TxMissingActiveAuth)
    );
    sign_tx(&mut signed, &bob.private_key, &fixture.db.get_chain_id().clone());
    // Now that bob has signed, it works.
    database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING).unwrap();

    // The same thing, but with a proposal.
    let mut pcop = ProposalCreateOperation {
        fee_paying_account: alice.id,
        proposed_ops: vec![OpWrapper {
            op: Operation::Custom(op.clone()),
        }],
        expiration_time: TimePointSec::from(fixture.head_block_time().0 + 10),
        ..ProposalCreateOperation::default()
    };
    let fee = pcop
        .calculate_fee(schedule.get::<ProposalCreateFeeParams>().unwrap())
        .unwrap();
    pcop.fee = Asset::new(fee.get(), AssetId::default());
    trx.operations = vec![Operation::ProposalCreate(pcop)];
    let mut signed = SignedTransaction::new(trx.clone(), Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    let processed =
        database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING)
            .unwrap();
    let pid = ProposalId::from_object_id(first_object_id(processed)).unwrap();

    // Bob is listed as a required approver.
    require_eq!(
        proposal(&fixture, pid)
            .required_active_approvals
            .iter()
            .filter(|id| **id == bob.id)
            .count(),
        1
    );

    // Add alice's approval.
    let mut puop = ProposalUpdateOperation {
        fee_paying_account: alice.id,
        proposal: pid,
        ..ProposalUpdateOperation::default()
    };
    puop.active_approvals_to_add.insert(alice.id);
    let fee = puop
        .calculate_fee(schedule.get::<ProposalUpdateFeeParams>().unwrap())
        .unwrap();
    puop.fee = Asset::new(fee.get(), AssetId::default());
    trx.operations = vec![Operation::ProposalUpdate(puop.clone())];
    let mut signed = SignedTransaction::new(trx.clone(), Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING).unwrap();

    // The proposal did not process without bob's approval.
    require_eq!(
        proposal(&fixture, pid)
            .required_active_approvals
            .iter()
            .filter(|id| **id == bob.id)
            .count(),
        1
    );

    // Add bob's approval.
    puop.active_approvals_to_add.clear();
    puop.active_approvals_to_add.insert(bob.id);
    trx.operations = vec![Operation::ProposalUpdate(puop)];
    let mut signed = SignedTransaction::new(trx, Vec::new());
    sign_tx(&mut signed, &alice.private_key, &fixture.db.get_chain_id().clone());
    sign_tx(&mut signed, &bob.private_key, &fixture.db.get_chain_id().clone());
    database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING).unwrap();

    // The proposal processed and left the database.
    require!(!proposal_exists(&fixture, pid));
}

/// `authority_tests/owner_delegation_test`.
#[test]
fn owner_delegation_test() {
    let mut fixture = fixture_for("owner_delegation_test", "authority_tests");
    actors!(fixture, alice, bob);

    let bob_active_key = private_key("bob_active");
    let bob_owner_key = private_key("bob_owner");

    fixture.trx_clear();

    // Make sure bob has different keys.
    let mut auo = AccountUpdateOperation {
        account: bob.id,
        active: Some(authority(1, &[by_key(&bob_active_key, 1)])),
        owner: Some(authority(1, &[by_key(&bob_owner_key, 1)])),
        ..AccountUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::AccountUpdate(auo.clone()));
    fixture.sign(&bob.private_key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    // Delegate alice's owner auth to herself and her active auth to bob.
    auo.account = alice.id;
    auo.active = Some(authority(1, &[by_account(bob.id, 1)]));
    auo.owner = Some(authority(1, &[by_account(alice.id, 1)]));
    fixture.trx.operations.push(Operation::AccountUpdate(auo.clone()));
    fixture.sign(&alice.private_key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    // Now bob has full control over alice's account.
    auo.account = alice.id;
    auo.active = None;
    auo.owner = Some(authority(1, &[by_account(bob.id, 1)]));
    fixture.trx.operations.push(Operation::AccountUpdate(auo));
    fixture.sign(&bob_active_key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
}

/// `authority_tests/missing_owner_auth_test`, reproducing issues 944 and 580.
#[test]
fn missing_owner_auth_test() {
    let mut fixture = fixture_for("missing_owner_auth_test", "authority_tests");
    actors!(fixture, alice);

    let alice_active_key = private_key("alice_active");
    let alice_owner_key = private_key("alice_owner");
    set_auth(
        &mut fixture,
        alice.id,
        authority(1, &[by_key(&alice_active_key, 1)]),
        authority(1, &[by_key(&alice_owner_key, 1)]),
    );

    // A transaction that needs the owner permission.
    let mut tx = SignedTransaction::new(Transaction::default(), Vec::new());
    let mut op = AccountUpdateOperation {
        account: alice.id,
        owner: Some(authority(1, &[by_key(&alice_active_key, 1)])),
        ..AccountUpdateOperation::default()
    };
    tx.transaction.operations.push(Operation::AccountUpdate(op.clone()));

    // Not signed: missing owner auth.
    for allow_non_immediate_owner in [false, true] {
        require_throw!(
            verify_tx(&fixture, &tx, allow_non_immediate_owner),
            error if ProtocolExceptionKind::from_code(error.code()) == Some(ProtocolExceptionKind::TxMissingOwnerAuth)
        );
    }

    // Signed with alice's active key: still missing owner auth.
    sign_tx(&mut tx, &alice_active_key, &fixture.db.get_chain_id().clone());
    for allow_non_immediate_owner in [false, true] {
        require_throw!(
            verify_tx(&fixture, &tx, allow_non_immediate_owner),
            error if ProtocolExceptionKind::from_code(error.code()) == Some(ProtocolExceptionKind::TxMissingOwnerAuth)
        );
    }

    // Signed with alice's owner key: no throw.
    tx.clear_signatures();
    sign_tx(&mut tx, &alice_owner_key, &fixture.db.get_chain_id().clone());
    verify_tx(&fixture, &tx, false).unwrap();
    verify_tx(&fixture, &tx, true).unwrap();

    // Signed with both alice's owner key and active key, it does not throw
    // due to issue 580.
    sign_tx(&mut tx, &alice_active_key, &fixture.db.get_chain_id().clone());
    verify_tx(&fixture, &tx, false).unwrap();
    verify_tx(&fixture, &tx, true).unwrap();

    // A transaction that needs the active permission.
    tx.clear();
    // `SignedTransaction::clear` does not invalidate the cached signees, and
    // `get_signature_keys` returns that cache when it is non-empty, so start
    // from a fresh transaction (the cache is not part of the C++ state).
    tx = SignedTransaction::new(tx.transaction.clone(), Vec::new());
    op.owner = None;
    op.active = Some(authority(1, &[by_key(&alice_owner_key, 1)]));
    tx.transaction.operations.push(Operation::AccountUpdate(op));

    // Not signed: missing active auth.
    for allow_non_immediate_owner in [false, true] {
        require_throw!(
            verify_tx(&fixture, &tx, allow_non_immediate_owner),
            error if ProtocolExceptionKind::from_code(error.code()) == Some(ProtocolExceptionKind::TxMissingActiveAuth)
        );
    }

    // Signed with alice's active key: no throw.
    sign_tx(&mut tx, &alice_active_key, &fixture.db.get_chain_id().clone());
    verify_tx(&fixture, &tx, false).unwrap();
    verify_tx(&fixture, &tx, true).unwrap();

    // Signed with alice's owner key: no throw.
    tx.clear_signatures();
    sign_tx(&mut tx, &alice_owner_key, &fixture.db.get_chain_id().clone());
    verify_tx(&fixture, &tx, false).unwrap();
    verify_tx(&fixture, &tx, true).unwrap();

    // Signed with both alice's owner key and active key: irrelevant sig.
    sign_tx(&mut tx, &alice_active_key, &fixture.db.get_chain_id().clone());
    for allow_non_immediate_owner in [false, true] {
        require_throw!(
            verify_tx(&fixture, &tx, allow_non_immediate_owner),
            error if ProtocolExceptionKind::from_code(error.code()) == Some(ProtocolExceptionKind::TxIrrelevantSig)
        );
    }
}

/// `authority_tests/nested_execution`.
#[test]
fn nested_execution() {
    let mut fixture = fixture_for("nested_execution", "authority_tests");
    actors!(fixture, alice, bob);
    fund(&mut fixture, alice.id);

    let target = TimePointSec::from(hardfork_core_214_time().0 + 3600);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let witness_count = fixture.db.get_global_properties().active_witnesses.len();

    let mut pco = ProposalCreateOperation {
        expiration_time: TimePointSec::from(fixture.head_block_time().0 + 60),
        fee_paying_account: alice.id,
        ..ProposalCreateOperation::default()
    };
    let inner = {
        pco.proposed_ops.push(OpWrapper {
            op: Operation::Transfer(TransferOperation {
                from: alice.id,
                to: bob.id,
                amount: core(10),
                ..TransferOperation::default()
            }),
        });
        fixture
            .trx
            .operations
            .push(Operation::ProposalCreate(pco.clone()));
        let processed = fixture.push_transaction().unwrap();
        fixture.trx_clear();
        pco.proposed_ops.clear();
        ProposalId::from_object_id(first_object_id(processed)).unwrap()
    };

    let mut nested = vec![inner];
    for _ in 0..witness_count * 2 {
        let pup = ProposalUpdateOperation {
            fee_paying_account: alice.id,
            proposal: *nested.last().unwrap(),
            active_approvals_to_add: {
                let mut set = protocol::auth::compat::FlatSet::new();
                set.insert(alice.id);
                set
            },
            ..ProposalUpdateOperation::default()
        };
        pco.proposed_ops.push(OpWrapper {
            op: Operation::ProposalUpdate(pup),
        });
        fixture
            .trx
            .operations
            .push(Operation::ProposalCreate(pco.clone()));
        let processed = fixture.push_transaction().unwrap();
        nested.push(ProposalId::from_object_id(first_object_id(processed)).unwrap());
        fixture.trx_clear();
        pco.proposed_ops.clear();
    }

    let pup = ProposalUpdateOperation {
        fee_paying_account: alice.id,
        proposal: *nested.last().unwrap(),
        active_approvals_to_add: {
            let mut set = protocol::auth::compat::FlatSet::new();
            set.insert(alice.id);
            set
        },
        ..ProposalUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::ProposalUpdate(pup));
    fixture.push_transaction().unwrap();

    // Every nested proposal executed successfully, so its object is removed.
    for (i, id) in nested.iter().enumerate().skip(1) {
        match fixture.db.get::<ProposalObject>(id.to_object_id()) {
            Err(_) => {}
            Ok(proposal) => {
                let last = nested.last().unwrap();
                let last_state = fixture
                    .db
                    .get::<ProposalObject>(last.to_object_id())
                    .map(|p| (p.required_active_approvals.clone(), p.available_active_approvals.clone(), p.fail_reason.clone()));
                panic!(
                    "nested[{i}] {id} exists: req_active={:?} avail_active={:?} fail_reason={:?}; last={last} {last_state:?}",
                    proposal.required_active_approvals,
                    proposal.available_active_approvals,
                    proposal.fail_reason
                )
            }
        }
    }
    // The inner one was not executed: its object still exists.
    fixture
        .db
        .get::<ProposalObject>(inner.to_object_id())
        .unwrap();
}

/// `authority_tests/issue_214`.
#[test]
fn issue_214() {
    let mut fixture = fixture_for("issue_214", "authority_tests");
    actors!(fixture, alice, bob);
    fund(&mut fixture, alice.id);

    let target = TimePointSec::from(hardfork_core_214_time().0 - 3600);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    // Bob proposes that alice transfer 500 CORE to himself.
    let top = TransferOperation {
        from: alice.id,
        to: bob.id,
        amount: core(500),
        ..TransferOperation::default()
    };
    let mut pop = ProposalCreateOperation {
        expiration_time: seconds_later(fixture.head_block_time(), DAY),
        fee_paying_account: bob.id,
        ..ProposalCreateOperation::default()
    };
    pop.proposed_ops.push(OpWrapper {
        op: Operation::Transfer(top.clone()),
    });
    fixture.trx.operations.push(Operation::ProposalCreate(pop.clone()));
    fixture.sign(&bob.private_key);
    let processed = push(&mut fixture).unwrap();
    let pid1 = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    fixture.trx_clear();

    // Bob wants to propose that alice confirm the first proposal.
    let mut pup = ProposalUpdateOperation {
        fee_paying_account: alice.id,
        proposal: pid1,
        ..ProposalUpdateOperation::default()
    };
    pup.active_approvals_to_add.insert(alice.id);
    pop.proposed_ops.clear();
    pop.proposed_ops.push(OpWrapper {
        op: Operation::ProposalUpdate(pup.clone()),
    });
    fixture.trx.operations.push(Operation::ProposalCreate(pop.clone()));
    fixture.sign(&bob.private_key);
    // Before HF_CORE_214, bob can't do that.
    require_throw!(
        push(&mut fixture),
        ChainError::Chain(message) if message == "Not allowed until hardfork 214"
    );
    fixture.trx_signatures.clear();

    {
        // Bob can create a proposal nesting the one containing the
        // proposal_update.
        let npop = ProposalCreateOperation {
            proposed_ops: vec![OpWrapper {
                op: Operation::ProposalCreate(pop.clone()),
            }],
            fee_paying_account: bob.id,
            expiration_time: seconds_later(fixture.head_block_time(), 2 * DAY),
            ..ProposalCreateOperation::default()
        };
        let mut ntx = Transaction::default();
        database_fixture::set_expiration(&fixture.db, &mut ntx);
        ntx.operations.push(Operation::ProposalCreate(npop));
        let mut signed = SignedTransaction::new(ntx, Vec::new());
        sign_tx(&mut signed, &bob.private_key, &fixture.db.get_chain_id().clone());
        let processed =
            database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING)
                .unwrap();
        let pid1a = ProposalId::from_object_id(first_object_id(processed)).unwrap();

        // But execution after confirming it fails.
        let npup = ProposalUpdateOperation {
            fee_paying_account: bob.id,
            proposal: pid1a,
            active_approvals_to_add: {
                let mut set = protocol::auth::compat::FlatSet::new();
                set.insert(bob.id);
                set
            },
            ..ProposalUpdateOperation::default()
        };
        let mut ntx = Transaction::default();
        database_fixture::set_expiration(&fixture.db, &mut ntx);
        ntx.operations.push(Operation::ProposalUpdate(npup));
        let mut signed = SignedTransaction::new(ntx, Vec::new());
        sign_tx(&mut signed, &bob.private_key, &fixture.db.get_chain_id().clone());
        database_fixture::push_transaction(&mut fixture.db, &signed, Database::SKIP_NOTHING)
            .unwrap();
        // Still exists.
        fixture
            .db
            .get::<ProposalObject>(pid1a.to_object_id())
            .unwrap();
    }

    let target = TimePointSec::from(hardfork_core_214_time().0 + 3600);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    fixture.sign(&bob.private_key);
    // After the HF the previously failed tx works too.
    let processed = push(&mut fixture).unwrap();
    let pid2 = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    fixture.trx_clear();

    // For completeness, alice confirms bob's second proposal.
    pup.proposal = pid2;
    fixture.trx.operations.push(Operation::ProposalUpdate(pup));
    fixture.sign(&alice.private_key);
    push(&mut fixture).unwrap();
    fixture.trx_clear();

    // Executing the second proposal confirmed the first, which executed.
    check_throw!(
        fixture.db.get::<ProposalObject>(pid1.to_object_id()),
        db_core::index::IndexError::NotFound(_)
    );
    check_throw!(
        fixture.db.get::<ProposalObject>(pid2.to_object_id()),
        db_core::index::IndexError::NotFound(_)
    );
    check_eq!(
        top.amount.amount.get(),
        fixture.get_balance(bob.id, top.amount.asset_id)
    );
}

/// `authority_tests/irrelevant_signatures`.
#[test]
fn irrelevant_signatures() {
    let mut fixture = fixture_for("irrelevant_signatures", "authority_tests");
    actors!(fixture, alice, bob);
    fund(&mut fixture, alice.id);

    let test2 = private_key("test-2");
    let test2_pub = public_key(&test2);
    let test3 = private_key("test-3");
    let test3_pub = public_key(&test3);

    require!(test2_pub.key_data < test3_pub.key_data);
    require!(test3_pub.to_address() < test2_pub.to_address());

    let auo = AccountUpdateOperation {
        account: alice.id,
        active: Some(authority(2, &[by_key(&test2, 2), by_key(&test3, 1)])),
        ..AccountUpdateOperation::default()
    };

    fixture.trx_clear();
    fixture.set_expiration();
    fixture.trx.operations.push(Operation::AccountUpdate(auo));
    fixture.sign(&alice.private_key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();

    fixture.trx.operations.push(Operation::Transfer(TransferOperation {
        amount: core(1),
        from: alice.id,
        to: bob.id,
        ..TransferOperation::default()
    }));
    fixture.sign(&test2);
    fixture.sign(&test3);
    fixture.push_transaction().unwrap();
}

/// `authority_tests/self_approving_proposal`.
#[test]
fn self_approving_proposal() {
    let mut fixture = fixture_for("self_approving_proposal", "authority_tests");
    actors!(fixture, alice);
    fund(&mut fixture, alice.id);

    fixture
        .generate_blocks_until(hardfork_core_1479_time(), true, SKIP_ALL)
        .unwrap();
    fixture.trx_clear();
    fixture.set_expiration();

    let zero = ProposalId::new(0).unwrap();
    let pup = ProposalUpdateOperation {
        fee_paying_account: alice.id,
        proposal: zero,
        active_approvals_to_add: {
            let mut set = protocol::auth::compat::FlatSet::new();
            set.insert(alice.id);
            set
        },
        ..ProposalUpdateOperation::default()
    };

    let pop = ProposalCreateOperation {
        proposed_ops: vec![OpWrapper {
            op: Operation::ProposalUpdate(pup.clone()),
        }],
        fee_paying_account: alice.id,
        expiration_time: seconds_later(fixture.head_block_time(), DAY),
        ..ProposalCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::ProposalCreate(pop));
    let processed = fixture.push_transaction().unwrap();
    let pid1 = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    fixture.trx_clear();
    require_eq!(pid1.to_object_id().instance(), 0);
    fixture
        .db
        .get::<ProposalObject>(pid1.to_object_id())
        .unwrap();

    fixture.trx.operations.push(Operation::ProposalUpdate(pup));
    fixture.push_transaction().unwrap();

    // The proposal failed and still exists.
    fixture
        .db
        .get::<ProposalObject>(pid1.to_object_id())
        .unwrap();
}

/// `authority_tests/self_deleting_proposal`.
#[test]
fn self_deleting_proposal() {
    let mut fixture = fixture_for("self_deleting_proposal", "authority_tests");
    actors!(fixture, alice);
    fund(&mut fixture, alice.id);

    fixture
        .generate_blocks_until(hardfork_core_1479_time(), true, SKIP_ALL)
        .unwrap();
    fixture.trx_clear();
    fixture.set_expiration();

    let zero = ProposalId::new(0).unwrap();
    let pdo = ProposalDeleteOperation {
        fee_paying_account: alice.id,
        proposal: zero,
        using_owner_authority: false,
        ..ProposalDeleteOperation::default()
    };

    let pop = ProposalCreateOperation {
        proposed_ops: vec![OpWrapper {
            op: Operation::ProposalDelete(pdo),
        }],
        fee_paying_account: alice.id,
        expiration_time: seconds_later(fixture.head_block_time(), DAY),
        ..ProposalCreateOperation::default()
    };
    fixture.trx.operations.push(Operation::ProposalCreate(pop));
    let processed = fixture.push_transaction().unwrap();
    let pid1 = ProposalId::from_object_id(first_object_id(processed)).unwrap();
    fixture.trx_clear();
    require_eq!(pid1.to_object_id().instance(), 0);
    fixture
        .db
        .get::<ProposalObject>(pid1.to_object_id())
        .unwrap();

    let pup = ProposalUpdateOperation {
        fee_paying_account: alice.id,
        proposal: zero,
        active_approvals_to_add: {
            let mut set = protocol::auth::compat::FlatSet::new();
            set.insert(alice.id);
            set
        },
        ..ProposalUpdateOperation::default()
    };
    fixture.trx.operations.push(Operation::ProposalUpdate(pup));
    fixture.push_transaction().unwrap();

    // The proposal failed and still exists.
    fixture
        .db
        .get::<ProposalObject>(pid1.to_object_id())
        .unwrap();
}
