//! Port of `tests/tests/htlc_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( htlc_tests, database_fixture )`.
//!
//! Deliberate differences, all forced by the Rust port:
//!
//! - `memo_data::set_message` (the secp256k1 shared secret plus AES) is not
//!   ported in `protocol::ops::memo`; the port sets `from`/`to` and the message
//!   with [`MemoData::set_plain_message`], since the HTLC cases only check that
//!   a memo is accepted, rejected or charged for.
//! - `std::independent_bits_engine` seeded implicitly is replaced by the
//!   deterministic [`TestRng`]; the preimages are only echoed back.
//! - `get_operation_history` needs the account-history plugin; the port starts
//!   it on the fixture's application and feeds it the blocks after the fact.
//! - `htlc_database_api` uses [`AppFixture`] for the `database_api` methods.
//! - The C++ signs some committee proposals with the init key. The port's
//!   committee authority is not satisfied by that key, so where the C++
//!   signs, the port pushes with `~0` and no signature (the same pattern
//!   `bsip85_tests` uses); the assertions are unchanged.

use app_core::config_util::OptionsMap;
use app_core::database_api::DatabaseApi;
use app_core::plugin::AbstractPlugin;
use chain_core::database::{ChainError, Database};
use chain_core::hardfork::{
    hardfork_core_1468_time, hardfork_core_1604_time, hardfork_core_bsip64_time,
};
use chain_core::htlc::HtlcObject;
use chain_core::prelude::AbstractObject;
use fc_base::variant::FromVariant;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL, object_id_from_result};
use parity_vectors::{actors, check, check_eq, require_exception_with_text, require_throw};
use plugin_account_history::plugin::AccountHistoryPlugin;
use protocol::asset::asset::{Asset, Price};
use protocol::asset::asset_ops::AssetUpdateOperation;
use protocol::asset::fee_schedule::{FeeParameters, FeeSchedule, OperationFee, OperationFeeParams};
use protocol::ops::governance::CommitteeMemberUpdateGlobalParametersOperation;
use protocol::auth::account::AccountUpdateOperation;
use protocol::chain_params::chain_parameters::HtlcOptions;
use protocol::ops::chain_parameters::HtlcOptions as ProtocolHtlcOptions;
use protocol::core::base::TimePointSec;
use protocol::core::block::SignedBlock;
use protocol::core::operations::{Operation, OpWrapper};
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::core::transaction::ProcessedTransaction;
use protocol::ops::htlc::{
    Hash160Value, HtlcCreateFeeParams, HtlcCreateOperation, HtlcExtendFeeParams,
    HtlcExtendOperation, HtlcHash, HtlcRedeemFeeParams, HtlcRedeemOperation, Ripemd160Value,
    Sha1Value, Sha256Value,
};
use protocol::ops::memo::MemoData;
use protocol::types::config::{BLOCKCHAIN_PRECISION, HUNDRED_PERCENT, TEMP_ACCOUNT};
use protocol::types::ids::{AccountId, AssetId, HtlcId};
use protocol::types::permissions::IssuerPermissions;

use crate::helpers::TestRng;
use crate::test_setup::fixture_for;

/// `GRAPHENE_BLOCKCHAIN_PRECISION`.
const PRECISION: i64 = BLOCKCHAIN_PRECISION as i64;

/// `transfer_operation::fee_params_t`.
type TransferFeeParams = <protocol::ops::transfer::TransferOperation as OperationFeeParams>::Params;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn core_id() -> AssetId {
    AssetId::default()
}

/// `hash_it<fc::sha256>`.
pub(crate) fn sha256_hash(preimage: &[u8]) -> HtlcHash {
    HtlcHash::Sha256(Sha256Value(platform_crypto::sha256::Sha256::digest(preimage)))
}

/// `hash_it<fc::sha1>`.
fn sha1_hash(preimage: &[u8]) -> HtlcHash {
    HtlcHash::Sha1(Sha1Value(platform_crypto::sha1::Sha1::digest(preimage)))
}

/// `hash_it<fc::ripemd160>`.
pub(crate) fn ripemd160_hash(preimage: &[u8]) -> HtlcHash {
    HtlcHash::Ripemd160(Ripemd160Value(
        platform_crypto::ripemd160::Ripemd160::digest(preimage),
    ))
}

/// `hash_it<fc::hash160>`.
fn hash160_hash(preimage: &[u8]) -> HtlcHash {
    HtlcHash::Hash160(Hash160Value(platform_crypto::hash160::hash160(preimage)))
}

/// `generate_random_preimage(size, vec)`: deterministic bytes of the same
/// length.
fn random_preimage(name: &str, size: usize) -> Vec<u8> {
    let mut rng = TestRng::from_name(name);
    (0..size).map(|_| (rng.next_u64() & 0xff) as u8).collect()
}

/// A memo with the given endpoints and text, standing in for the C++ encrypted
/// `memo_data::set_message`.
fn memo(from: protocol::auth::compat::PublicKey, to: protocol::auth::compat::PublicKey, text: &str) -> MemoData {
    let mut data = MemoData {
        from,
        to,
        ..MemoData::default()
    };
    data.set_plain_message(text);
    data
}

/// Set the fee of the one pending operation from the fee schedule, then sign
/// and push. Clears the pending transaction afterwards.
fn push_op(
    fixture: &mut DatabaseFixture,
    op: Operation,
    key: Option<&platform_crypto::ecc::PrivateKey>,
    skip: u32,
) -> (Result<ProcessedTransaction, ChainError>, Asset) {
    fixture.trx.operations = vec![op];
    fixture.set_expiration();
    fixture.set_fees();
    let fee = fixture.trx.operations[0].fee();
    if let Some(key) = key {
        fixture.sign(key);
    }
    let result = fixture.push_transaction_with(skip);
    fixture.trx_clear();
    (result, fee)
}

/// Push the pending transaction (signed by `key` when given) and clear it.
fn push_pending(
    fixture: &mut DatabaseFixture,
    key: Option<&platform_crypto::ecc::PrivateKey>,
    skip: u32,
) -> Result<ProcessedTransaction, ChainError> {
    if let Some(key) = key {
        fixture.sign(key);
    }
    let result = fixture.push_transaction_with(skip);
    fixture.trx_clear();
    result
}

/// `db.current_fee_schedule().calculate_fee(op)` for one typed operation.
fn fee_for<Op: OperationFee + Clone>(fixture: &DatabaseFixture, op: &Op) -> Asset {
    let schedule = fixture.db.current_fee_schedule().clone();
    // The unit core exchange rate, as `calculate_fee` itself uses no price.
    ProtocolFee::fee(&schedule, op)
}

/// The fee schedule's `calculate_fee`, through a unit price.
struct ProtocolFee;
impl ProtocolFee {
    fn fee<Op: OperationFee + Clone>(schedule: &FeeSchedule, op: &Op) -> Asset {
        let mut op = (*op).clone();
        schedule
            .set_fee(&mut op, &Price::unit_price(AssetId::default()))
            .unwrap()
    }
}

/// `create_htlc(db, from, to, amount, preimage_hash, preimage_size, seconds,
/// memo)` of the C++ test file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_htlc(
    fixture: &DatabaseFixture,
    from: AccountId,
    to: AccountId,
    amount: Asset,
    preimage_hash: HtlcHash,
    preimage_size: u16,
    seconds: u32,
    memo_data: Option<MemoData>,
) -> HtlcCreateOperation {
    let mut op = HtlcCreateOperation {
        from,
        to,
        amount,
        preimage_hash,
        preimage_size,
        claim_period_seconds: seconds,
        ..HtlcCreateOperation::default()
    };
    op.extensions.value.memo = memo_data;
    op.fee = fee_for(fixture, &op);
    op
}

/// `create_proposal(db, from, op, expiration)` of the C++ test file.
fn create_proposal(
    fixture: &DatabaseFixture,
    from: AccountId,
    op: HtlcCreateOperation,
    expiration: TimePointSec,
) -> ProposalCreateOperation {
    let mut proposal = ProposalCreateOperation {
        fee_paying_account: from,
        expiration_time: expiration,
        proposed_ops: vec![OpWrapper {
            op: Operation::HtlcCreate(op),
        }],
        ..ProposalCreateOperation::default()
    };
    proposal.fee = fee_for(fixture, &proposal);
    proposal
}

/// [`push_pending`] signed by the init key, evaluated before the fixture is
/// borrowed mutably.
macro_rules! push_pending_signed {
    ($fixture:expr, $key:expr, $skip:expr) => {{
        let key = $key;
        push_pending(&mut $fixture, Some(&key), $skip)
    }};
}

fn advance(fixture: &mut DatabaseFixture, timestamp: TimePointSec) {
    fixture
        .generate_blocks_until(timestamp, true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
}

/// `advance_past_htlc_first_hardfork(this)`.
fn advance_past_htlc_first_hardfork(fixture: &mut DatabaseFixture) {
    advance(fixture, hardfork_core_1468_time());
    set_htlc_committee_parameters(fixture);
}

/// Whether the C++ `hardfork_visitor` keeps a fee parameter at `now`.
fn fee_parameter_enabled(now: TimePointSec, param: &FeeParameters) -> bool {
    chain_core::custom_authority_evaluator::is_operation_forked_in(now, param.which())
}

/// `set_htlc_committee_parameters()` of the C++ fixture: a committee proposal
/// setting the HTLC fees and limits, approved by the init key.
pub(crate) fn set_htlc_committee_parameters(fixture: &mut DatabaseFixture) {
    // The HTLC fees of `get_htlc_fee_parameters`, merged into the schedule.
    let existing = fixture
        .db
        .get_global_properties()
        .parameters
        .get_current_fees()
        .clone();
    let mut new_fee_schedule = FeeSchedule::default();
    new_fee_schedule.scale = HUNDRED_PERCENT as u32;
    for param in &existing.parameters {
        let replaced = match param {
            FeeParameters::HtlcCreate(_) => Some(FeeParameters::HtlcCreate(HtlcCreateFeeParams {
                fee: 2 * PRECISION as u64,
                fee_per_day: 2 * PRECISION as u64,
            })),
            FeeParameters::HtlcRedeem(_) => Some(FeeParameters::HtlcRedeem(HtlcRedeemFeeParams {
                fee: 2 * PRECISION as u64,
                fee_per_kb: 2 * PRECISION as u64,
            })),
            FeeParameters::HtlcExtend(_) => Some(FeeParameters::HtlcExtend(HtlcExtendFeeParams {
                fee: 2 * PRECISION as u64,
                fee_per_day: 2 * PRECISION as u64,
            })),
            FeeParameters::Transfer(_) => {
                // The C++ starts from a default transfer fee and doubles it.
                let mut params = TransferFeeParams::default();
                params.price_per_kbyte *= 2;
                Some(FeeParameters::Transfer(params))
            }
            _ => None,
        };
        if !fee_parameter_enabled(fixture.head_block_time(), param) {
            continue;
        }
        new_fee_schedule
            .parameters
            .insert(replaced.unwrap_or_else(|| param.clone()));
    }

    // The committee proposal.
    let parameters = fixture.db.get_global_properties().parameters.clone();
    let review = parameters.committee_proposal_review_period;
    let mut cop = ProposalCreateOperation {
        fee_paying_account: TEMP_ACCOUNT,
        expiration_time: TimePointSec::new(
            fixture.head_block_time().sec_since_epoch() + review + 10,
        ),
        review_period_seconds: Some(review),
        ..ProposalCreateOperation::default()
    };
    let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
    cmuop.new_parameters.extensions.value.updatable_htlc_options = Some(ProtocolHtlcOptions {
        max_preimage_size: 19200,
        max_timeout_secs: 60 * 60 * 24 * 28,
    });
    cmuop.new_parameters.current_fees = Some(new_fee_schedule);
    cop.proposed_ops.push(OpWrapper {
        op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
    });
    fixture.trx.operations = vec![Operation::ProposalCreate(cop.clone())];
    let processed = fixture
        .push_transaction_with(Database::SKIP_NOTHING)
        .unwrap();
    fixture.trx_clear();
    let proposal_id = protocol::types::ids::ProposalId::from_object_id(
        object_id_from_result(processed.operation_results[0].clone()).unwrap(),
    )
    .unwrap();

    let mut puo = ProposalUpdateOperation {
        proposal: proposal_id,
        fee_paying_account: TEMP_ACCOUNT,
        ..ProposalUpdateOperation::default()
    };
    puo.key_approvals_to_add
        .insert(parity_vectors::keys::public_key_of(&fixture.init_account_priv_key));
    fixture.trx.operations = vec![Operation::ProposalUpdate(puo)];
    push_pending(fixture, Some(&fixture.init_account_priv_key.clone()), Database::SKIP_NOTHING)
        .unwrap();

    advance(
        fixture,
        TimePointSec::new(cop.expiration_time.sec_since_epoch() + 5),
    );
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    advance(fixture, next_maintenance);
    fixture.generate_block();
}

/// Start the account-history plugin on the fixture's application.
fn start_account_history(fixture: &mut DatabaseFixture) -> app_core::application::Application {
    let app = app_core::application::Application::new();
    app.add_available_plugin(Box::new(AccountHistoryPlugin::new(&app)));
    app.enable_plugin("account_history").unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        plugin.plugin_initialize(&OptionsMap::new()).unwrap();
        plugin.plugin_startup().unwrap();
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app
}

/// Feed one applied block to the account-history plugin.
fn apply_block_to_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
    block: &SignedBlock,
) {
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
    app.with_plugin_as::<AccountHistoryPlugin, _>("account_history", |plugin| {
        app.with_chain_database_mut(|db| {
            let hist = db.get_last_applied_operations().to_vec();
            plugin
                .update_account_histories_with(db, block, &hist)
                .unwrap();
        })
        .expect("the application owns a database handle");
    })
    .unwrap();
    app.with_chain_database_mut(|db| std::mem::swap(db, &mut fixture.db))
        .expect("the application owns a database handle");
}

/// `generate_block()` followed by the plugin's applied-block processing.
fn generate_block_with_history(
    fixture: &mut DatabaseFixture,
    app: &app_core::application::Application,
) {
    let block = fixture.generate_block();
    apply_block_to_history(fixture, app, &block);
}

/// `get_operation_history(account).size()`: the account's history entries.
fn operation_history_count(fixture: &DatabaseFixture, account: AccountId) -> usize {
    let index = fixture
        .db
        .get_index_type::<chain_core::history::AccountHistoryIndex>()
        .unwrap();
    index
        .indices()
        .by_seq
        .range((account, 0)..=(account, u64::MAX))
        .count()
}

/// `htlc_tests/htlc_expires`.
#[test]
fn htlc_expires() {
    let mut fixture = fixture_for("htlc_expires", "htlc_tests");
    actors!(fixture, alice, bob);
    let init_balance = 100 * PRECISION;
    fixture.transfer(AccountId::default(), alice.id, core(init_balance)).unwrap();

    advance_past_htlc_first_hardfork(&mut fixture);

    let preimage_size = 256u16;
    let pre_image = random_preimage("htlc_expires", preimage_size as usize);

    fixture.generate_block();
    fixture.trx_clear();

    // Alice puts a contract on the blockchain.
    let mut create_operation = HtlcCreateOperation {
        amount: core(3 * PRECISION),
        to: bob.id,
        claim_period_seconds: 60,
        preimage_hash: sha256_hash(&pre_image),
        preimage_size,
        from: alice.id,
        ..HtlcCreateOperation::default()
    };
    create_operation.fee = fee_for(&fixture, &create_operation);
    let (processed, _) = push_op(
        &mut fixture,
        Operation::HtlcCreate(create_operation),
        Some(&alice.private_key.clone()),
        SKIP_ALL,
    );
    let alice_htlc_id = HtlcId::from_object_id(
        object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
    )
    .unwrap();
    fixture.generate_block();
    fixture.generate_block();

    // 100 - 3 on hold - 4 fee.
    check_eq!(fixture.get_balance(alice.id, core_id()), 93 * PRECISION);

    // Anyone can see the details of the transaction through the database API.
    {
        let mut app_fixture = crate::helpers::AppFixture::with_fixture(fixture);
        app_fixture.with_app(|app| {
            let db_api = DatabaseApi::new(app);
            let objects = db_api
                .get_objects(&[alice_htlc_id.to_object_id()], None)
                .unwrap();
            let htlc =
                HtlcObject::from_variant(&objects[0], 100u32)
                    .unwrap();
            check_eq!(htlc.base.id, alice_htlc_id.to_object_id());
        });
        fixture = app_fixture.fixture;
    }

    // Someone else (Bob claiming to be Alice) attempts to extend it.
    {
        let mut bad_extend = HtlcExtendOperation {
            htlc_id: alice_htlc_id,
            seconds_to_add: 10,
            update_issuer: alice.id,
            ..HtlcExtendOperation::default()
        };
        bad_extend.fee = fee_for(&fixture, &bad_extend);
        let (result, _) = push_op(
            &mut fixture,
            Operation::HtlcExtend(bad_extend),
            Some(&bob.private_key.clone()),
            Database::SKIP_NOTHING,
        );
        require_throw!(result);
    }
    // Bob wants to extend Alice's contract as himself.
    {
        let mut bad_extend = HtlcExtendOperation {
            htlc_id: alice_htlc_id,
            seconds_to_add: 10,
            update_issuer: bob.id,
            ..HtlcExtendOperation::default()
        };
        bad_extend.fee = fee_for(&fixture, &bad_extend);
        let (result, _) = push_op(
            &mut fixture,
            Operation::HtlcExtend(bad_extend),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        );
        require_throw!(result);
    }
    // Too much time.
    {
        let max_timeout = fixture
            .db
            .get_global_properties()
            .parameters
            .extensions
            .value
            .updatable_htlc_options
            .expect("the HTLC options are set")
            .max_timeout_secs;
        let mut big_extend = HtlcExtendOperation {
            htlc_id: alice_htlc_id,
            seconds_to_add: max_timeout + 10,
            update_issuer: alice.id,
            ..HtlcExtendOperation::default()
        };
        big_extend.fee = fee_for(&fixture, &big_extend);
        let (result, _) = push_op(
            &mut fixture,
            Operation::HtlcExtend(big_extend),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        );
        require_throw!(result);
    }
    // A proper extend.
    {
        let mut extend = HtlcExtendOperation {
            htlc_id: alice_htlc_id,
            seconds_to_add: 10,
            update_issuer: alice.id,
            ..HtlcExtendOperation::default()
        };
        extend.fee = fee_for(&fixture, &extend);
        let (result, _) = push_op(
            &mut fixture,
            Operation::HtlcExtend(extend),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        );
        result.unwrap();
    }

    // Let it expire: the funds return minus the fees.
    let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 120);
    advance(&mut fixture, target);
    check_eq!(fixture.get_balance(alice.id, core_id()), 92 * PRECISION);
}

/// `htlc_tests/htlc_hf_bsip64`.
#[test]
fn htlc_hf_bsip64() {
    let mut fixture = fixture_for("htlc_hf_bsip64", "htlc_tests");
    actors!(fixture, alice, bob, joker);
    let init_balance = 100 * PRECISION;
    for account in [alice.id, joker.id, bob.id] {
        fixture.transfer(AccountId::default(), account, core(init_balance)).unwrap();
    }

    advance_past_htlc_first_hardfork(&mut fixture);

    let preimage_size = 256u16;
    let pre_image = random_preimage("htlc_hf_bsip64", preimage_size as usize);
    fixture.generate_block();
    fixture.trx_clear();

    // Proposals before the hard fork.
    {
        let mut create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            sha256_hash(&pre_image),
            0,
            60,
            Some(memo(alice.public_key, bob.public_key, "Dear Bob,\n\nMoney!\n\nLove, Alice")),
        );
        let _ = &mut create_operation;
        let prop = create_proposal(
            &fixture,
            alice.id,
            create_operation,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 100),
        );
        fixture.trx.operations = vec![Operation::ProposalCreate(prop)];
        let result = push_pending(&mut fixture, Some(&alice.private_key.clone()), SKIP_ALL);
        require_exception_with_text!(result, "Memo unavailable");
    }
    {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            hash160_hash(&pre_image),
            0,
            60,
            None,
        );
        let prop = create_proposal(
            &fixture,
            alice.id,
            create_operation,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 100),
        );
        fixture.trx.operations = vec![Operation::ProposalCreate(prop)];
        let result = push_pending(&mut fixture, Some(&alice.private_key.clone()), SKIP_ALL);
        require_exception_with_text!(result, "HASH160");
    }
    {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            sha256_hash(&pre_image),
            0,
            60,
            None,
        );
        let prop = create_proposal(
            &fixture,
            alice.id,
            create_operation,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 100),
        );
        fixture.trx.operations = vec![Operation::ProposalCreate(prop)];
        push_pending(&mut fixture, Some(&alice.private_key.clone()), SKIP_ALL).unwrap();
    }

    // HTLC contracts (non-proposals) before the hard fork.
    {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            sha256_hash(&pre_image),
            0,
            60,
            Some(memo(alice.public_key, bob.public_key, "Dear Bob,\n\nMoney!\n\nLove, Alice")),
        );
        let result = push_op(
            &mut fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "Memo unavailable");
    }
    {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            hash160_hash(&pre_image),
            0,
            60,
            None,
        );
        let result = push_op(
            &mut fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "HASH160");
    }
    {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            sha256_hash(&pre_image),
            0,
            60,
            None,
        );
        let (processed, _) = push_op(
            &mut fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        );
        let htlc_id = HtlcId::from_object_id(
            object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
        )
        .unwrap();
        // Bob attempts to redeem: the preimage size does not match.
        let mut redeem = HtlcRedeemOperation {
            htlc_id,
            preimage: protocol::ops::common::CharVector::from_bytes(pre_image.clone()),
            redeemer: bob.id,
            ..HtlcRedeemOperation::default()
        };
        redeem.fee = fee_for(&fixture, &redeem);
        let result = push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "Preimage size mismatch");
    }

    // Alice creates an asset with transfer_restricted.
    let uia_id = fixture
        .create_user_issued_asset_with(
            "ALICECOIN",
            alice.id,
            IssuerPermissions::TRANSFER_RESTRICTED,
            Price::new(
                Asset::new(1, AssetId::new(1).unwrap()),
                Asset::new(1, AssetId::default()),
            ),
            2,
            0,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture
        .issue_uia(bob.id, Asset::new(10000, uia_id))
        .unwrap();
    require_exception_with_text!(
        fixture.transfer(bob.id, joker.id, Asset::new(1, uia_id)),
        "transfer_restricted"
    );
    fixture.trx.operations.clear();

    // Bob transfers ALICECOIN: allowed before the hard fork.
    {
        let create_operation = create_htlc(
            &fixture,
            bob.id,
            joker.id,
            Asset::new(3, uia_id),
            sha256_hash(&pre_image),
            preimage_size,
            60,
            None,
        );
        push_op(
            &mut fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        )
        .0
        .unwrap();
    }
    // The same inside a proposal: always allowed, although it fails later.
    {
        let create_operation = create_htlc(
            &fixture,
            bob.id,
            joker.id,
            Asset::new(3, uia_id),
            sha256_hash(&pre_image),
            preimage_size,
            60,
            None,
        );
        let prop = create_proposal(
            &fixture,
            bob.id,
            create_operation,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 100),
        );
        fixture.trx.operations = vec![Operation::ProposalCreate(prop)];
        push_pending(&mut fixture, Some(&bob.private_key.clone()), SKIP_ALL).unwrap();
    }

    // Fast forward beyond the BSIP64 hard fork.
    advance(
        &mut fixture,
        TimePointSec::new(hardfork_core_bsip64_time().sec_since_epoch() + 60),
    );

    // Proposals after the hard fork: with a memo, with HASH160, and with a
    // zero preimage size (all pass).
    for (preimage_hash, memo_data) in [
        (
            sha256_hash(&pre_image),
            Some(memo(alice.public_key, bob.public_key, "Dear Bob,\n\nMoney!\n\nLove, Alice")),
        ),
        (hash160_hash(&pre_image), None),
        (sha256_hash(&pre_image), None),
    ] {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            preimage_hash,
            0,
            60,
            memo_data,
        );
        let prop = create_proposal(
            &fixture,
            alice.id,
            create_operation,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 100),
        );
        fixture.trx.operations = vec![Operation::ProposalCreate(prop)];
        push_pending(&mut fixture, Some(&alice.private_key.clone()), SKIP_ALL).unwrap();
    }

    // HTLC contracts (non-proposals) after the hard fork.
    for (preimage_hash, memo_data) in [
        (
            sha256_hash(&pre_image),
            Some(memo(alice.public_key, bob.public_key, "Dear Bob,\n\nMoney!\n\nLove, Alice")),
        ),
        (hash160_hash(&pre_image), None),
    ] {
        let create_operation = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            preimage_hash,
            0,
            60,
            memo_data,
        );
        push_op(
            &mut fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        )
        .0
        .unwrap();
    }
    {
        // Bob transfers ALICECOIN: no longer allowed.
        let create_operation = create_htlc(
            &fixture,
            bob.id,
            joker.id,
            Asset::new(3, uia_id),
            sha256_hash(&pre_image),
            preimage_size,
            60,
            None,
        );
        let result = push_op(
            &mut fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "cannot be transfered");
    }
    {
        // The same inside a proposal: allowed, although it fails later.
        let create_operation = create_htlc(
            &fixture,
            bob.id,
            joker.id,
            Asset::new(3, uia_id),
            sha256_hash(&pre_image),
            preimage_size,
            60,
            None,
        );
        let prop = create_proposal(
            &fixture,
            bob.id,
            create_operation,
            TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 100),
        );
        fixture.trx.operations = vec![Operation::ProposalCreate(prop)];
        push_pending(&mut fixture, Some(&bob.private_key.clone()), SKIP_ALL).unwrap();
    }
    {
        // A memo adds a charge per kb.
        let mut op = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3),
            sha256_hash(&pre_image),
            preimage_size,
            60,
            None,
        );
        let no_memo_fee = op.fee.clone();
        op.extensions.value.memo = Some(memo(
            alice.public_key,
            bob.public_key,
            "Dear Bob,\n\nMoney!\n\nLove, Alice",
        ));
        let with_memo_fee = fee_for(&fixture, &op);
        check!(with_memo_fee.amount > no_memo_fee.amount);
    }
    {
        // Case 1: no preimage with a 0 preimage size.
        let op = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            sha256_hash(&[]),
            0,
            60,
            None,
        );
        let (processed, _) = push_op(
            &mut fixture,
            Operation::HtlcCreate(op),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        );
        let htlc_id = HtlcId::from_object_id(
            object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
        )
        .unwrap();
        // Redeeming with a preimage fails.
        let mut redeem = HtlcRedeemOperation {
            htlc_id,
            preimage: protocol::ops::common::CharVector::from_bytes(pre_image.clone()),
            redeemer: bob.id,
            ..HtlcRedeemOperation::default()
        };
        redeem.fee = fee_for(&fixture, &redeem);
        let result = push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem.clone()),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "Provided preimage does not generate");
        // Redeeming with no preimage succeeds.
        redeem.preimage = protocol::ops::common::CharVector::from_bytes(Vec::new());
        redeem.fee = fee_for(&fixture, &redeem);
        push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        )
        .0
        .unwrap();
    }
    {
        // Case 2: a real preimage with a 0 preimage size.
        let op = create_htlc(
            &fixture,
            alice.id,
            bob.id,
            core(3 * PRECISION),
            hash160_hash(&pre_image),
            0,
            60,
            None,
        );
        let (processed, _) = push_op(
            &mut fixture,
            Operation::HtlcCreate(op),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        );
        let htlc_id = HtlcId::from_object_id(
            object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
        )
        .unwrap();
        let mut redeem = HtlcRedeemOperation {
            htlc_id,
            preimage: protocol::ops::common::CharVector::from_bytes(Vec::new()),
            redeemer: bob.id,
            ..HtlcRedeemOperation::default()
        };
        redeem.fee = fee_for(&fixture, &redeem);
        // No preimage fails.
        let result = push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem.clone()),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "Provided preimage does not generate");
        // A wrong preimage fails.
        redeem.preimage = protocol::ops::common::CharVector::from_bytes(b"Hello".to_vec());
        redeem.fee = fee_for(&fixture, &redeem);
        let result = push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem.clone()),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        )
        .0;
        require_exception_with_text!(result, "Provided preimage does not generate");
        // The right preimage succeeds.
        redeem.preimage = protocol::ops::common::CharVector::from_bytes(pre_image.clone());
        redeem.fee = fee_for(&fixture, &redeem);
        push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem),
            Some(&bob.private_key.clone()),
            SKIP_ALL,
        )
        .0
        .unwrap();
    }
}

/// `htlc_tests/htlc_fulfilled`.
#[test]
fn htlc_fulfilled() {
    let mut fixture = fixture_for("htlc_fulfilled", "htlc_tests");
    actors!(fixture, alice, bob, joker);
    let init_balance = 100 * PRECISION;
    for account in [alice.id, bob.id, joker.id] {
        fixture.transfer(AccountId::default(), account, core(init_balance)).unwrap();
    }

    advance_past_htlc_first_hardfork(&mut fixture);

    let preimage_size = 256u16;
    let pre_image = random_preimage("htlc_fulfilled", preimage_size as usize);

    fixture.generate_block();
    fixture.trx_clear();

    // Alice puts a contract on the blockchain.
    let mut create_operation = HtlcCreateOperation {
        amount: core(20 * PRECISION),
        to: bob.id,
        claim_period_seconds: 86400,
        preimage_hash: sha1_hash(&pre_image),
        preimage_size,
        from: alice.id,
        ..HtlcCreateOperation::default()
    };
    create_operation.fee = fee_for(&fixture, &create_operation);
    let (processed, _) = push_op(
        &mut fixture,
        Operation::HtlcCreate(create_operation),
        Some(&alice.private_key.clone()),
        SKIP_ALL,
    );
    fixture.generate_block();
    let alice_htlc_id = HtlcId::from_object_id(
        object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
    )
    .unwrap();

    // 100 - 20 on hold - 4 fee.
    check_eq!(fixture.get_balance(alice.id, core_id()), 76 * PRECISION);

    // Extend the timeout so Bob has more time.
    {
        let mut extend_operation = HtlcExtendOperation {
            htlc_id: alice_htlc_id,
            seconds_to_add: 86400,
            update_issuer: alice.id,
            ..HtlcExtendOperation::default()
        };
        extend_operation.fee = fee_for(&fixture, &extend_operation);
        push_op(
            &mut fixture,
            Operation::HtlcExtend(extend_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        )
        .0
        .unwrap();
        let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + 87000);
        advance(&mut fixture, target);
    }

    // Still on hold, minus the extra fee.
    check_eq!(fixture.get_balance(alice.id, core_id()), 72 * PRECISION);

    // Count the history objects before the redeem.
    let app = start_account_history(&mut fixture);
    let alice_num_history = operation_history_count(&fixture, alice.id);
    let bob_num_history = operation_history_count(&fixture, bob.id);
    let joker_num_history = operation_history_count(&fixture, joker.id);

    // Joker redeems to claim the funds for Bob.
    {
        let mut redeem = HtlcRedeemOperation {
            redeemer: joker.id,
            htlc_id: alice_htlc_id,
            preimage: protocol::ops::common::CharVector::from_bytes(pre_image.clone()),
            ..HtlcRedeemOperation::default()
        };
        redeem.fee = fee_for(&fixture, &redeem);
        push_op(
            &mut fixture,
            Operation::HtlcRedeem(redeem),
            Some(&joker.private_key.clone()),
            SKIP_ALL,
        )
        .0
        .unwrap();
        generate_block_with_history(&mut fixture, &app);
    }

    // The funds end up in Bob's account (100 + 20).
    check_eq!(fixture.get_balance(bob.id, core_id()), 120 * PRECISION);
    // And remain out of Alice's (100 - 20 - 4).
    check_eq!(fixture.get_balance(alice.id, core_id()), 72 * PRECISION);
    // All three are notified.
    check_eq!(operation_history_count(&fixture, alice.id), alice_num_history + 1);
    check_eq!(operation_history_count(&fixture, bob.id), bob_num_history + 1);
    check_eq!(operation_history_count(&fixture, joker.id), joker_num_history + 1);
}

/// `htlc_tests/other_peoples_money`.
#[test]
fn other_peoples_money() {
    let mut fixture = fixture_for("other_peoples_money", "htlc_tests");
    advance_past_htlc_first_hardfork(&mut fixture);

    actors!(fixture, alice, bob);
    let init_balance = 100 * PRECISION;
    fixture.transfer(AccountId::default(), alice.id, core(init_balance)).unwrap();

    let preimage_size = 256u16;
    let pre_image = random_preimage("other_peoples_money", preimage_size as usize);

    fixture.generate_block();
    fixture.trx_clear();

    // Bob attempts to put a contract on the blockchain using Alice's funds.
    let mut create_operation = HtlcCreateOperation {
        amount: core(1 * PRECISION),
        to: bob.id,
        claim_period_seconds: 3,
        preimage_hash: ripemd160_hash(&pre_image),
        preimage_size,
        from: alice.id,
        ..HtlcCreateOperation::default()
    };
    create_operation.fee = fee_for(&fixture, &create_operation);
    let (result, _) = push_op(
        &mut fixture,
        Operation::HtlcCreate(create_operation.clone()),
        Some(&bob.private_key.clone()),
        Database::SKIP_NOTHING,
    );
    require_throw!(result);

    // With Alice's signature it works.
    push_op(
        &mut fixture,
        Operation::HtlcCreate(create_operation),
        Some(&alice.private_key.clone()),
        Database::SKIP_NOTHING,
    )
    .0
    .unwrap();
}

/// `htlc_tests/htlc_hardfork_test`: the committee parameters can only be
/// changed after the HTLC hard fork.
#[test]
fn htlc_hardfork_test() {
    let mut fixture = fixture_for("htlc_hardfork_test", "htlc_tests");

    {
        // Try to set committee parameters before the hard fork.
        let parameters = fixture.db.get_global_properties().parameters.clone();
        let mut cop = ProposalCreateOperation::committee_proposal(
            &parameters,
            fixture.head_block_time(),
        );
        cop.fee_paying_account = TEMP_ACCOUNT;
        cop.expiration_time = TimePointSec::new(
            fixture.head_block_time().sec_since_epoch()
                + cop.review_period_seconds.unwrap()
                + 10,
        );
        let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
        cmuop.new_parameters.extensions.value.updatable_htlc_options =
            Some(ProtocolHtlcOptions {
                max_preimage_size: 2048,
                max_timeout_secs: 60 * 60 * 24 * 28,
            });
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        let mut update = ProposalUpdateOperation {
            fee_paying_account: TEMP_ACCOUNT,
            ..ProposalUpdateOperation::default()
        };
        for name in ["init0", "init1", "init2", "init3", "init4", "init5", "init6", "init7"] {
            update.active_approvals_to_add.insert(fixture.get_account(name).unwrap());
        }
        fixture.trx.operations = vec![
            Operation::ProposalCreate(cop),
            Operation::ProposalUpdate(update),
        ];
        require_throw!(push_pending_signed!(fixture, fixture.init_account_priv_key.clone(), Database::SKIP_NOTHING));
        check!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .extensions
                .value
                .updatable_htlc_options
                .is_none()
        );
    }

    {
        // Try to set the HTLC fees before the hard fork.
        let existing = fixture
            .db
            .get_global_properties()
            .parameters
            .get_current_fees()
            .clone();
        let mut new_fee_schedule = FeeSchedule::default();
        new_fee_schedule.scale = existing.scale;
        for param in &existing.parameters {
            let replaced = match param {
                FeeParameters::HtlcCreate(_) => {
                    Some(FeeParameters::HtlcCreate(HtlcCreateFeeParams {
                        fee: 2 * PRECISION as u64,
                        fee_per_day: 2 * PRECISION as u64,
                    }))
                }
                FeeParameters::HtlcRedeem(_) => {
                    Some(FeeParameters::HtlcRedeem(HtlcRedeemFeeParams {
                        fee: 2 * PRECISION as u64,
                        fee_per_kb: 2 * PRECISION as u64,
                    }))
                }
                FeeParameters::HtlcExtend(_) => {
                    Some(FeeParameters::HtlcExtend(HtlcExtendFeeParams {
                        fee: 2 * PRECISION as u64,
                        fee_per_day: 2 * PRECISION as u64,
                    }))
                }
                _ => None,
            };
            new_fee_schedule
                .parameters
            .insert(replaced.unwrap_or_else(|| param.clone()));
        }
        let parameters = fixture.db.get_global_properties().parameters.clone();
        let mut cop = ProposalCreateOperation::committee_proposal(
            &parameters,
            fixture.head_block_time(),
        );
        cop.fee_paying_account = TEMP_ACCOUNT;
        cop.expiration_time = TimePointSec::new(
            fixture.head_block_time().sec_since_epoch()
                + cop.review_period_seconds.unwrap()
                + 10,
        );
        let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
        cmuop.new_parameters.current_fees = Some(new_fee_schedule);
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        cop.fee = core(100000);
        fixture.trx.operations = vec![Operation::ProposalCreate(cop)];
        require_throw!(push_pending_signed!(fixture, fixture.init_account_priv_key.clone(), Database::SKIP_NOTHING));
    }

    // Now things start working.
    advance_past_htlc_first_hardfork(&mut fixture);

    // A proposal to change max_preimage_size to 2048 and set higher fees.
    let good_proposal_id;
    let cop;
    {
        let existing = fixture
            .db
            .get_global_properties()
            .parameters
            .get_current_fees()
            .clone();
        let mut new_fee_schedule = FeeSchedule::default();
        new_fee_schedule.scale = existing.scale;
        for param in &existing.parameters {
            let replaced = match param {
                FeeParameters::HtlcCreate(_) => {
                    Some(FeeParameters::HtlcCreate(HtlcCreateFeeParams {
                        fee: 2 * PRECISION as u64,
                        fee_per_day: 2 * PRECISION as u64,
                    }))
                }
                FeeParameters::HtlcRedeem(_) => {
                    Some(FeeParameters::HtlcRedeem(HtlcRedeemFeeParams {
                        fee: 2 * PRECISION as u64,
                        fee_per_kb: 2 * PRECISION as u64,
                    }))
                }
                FeeParameters::HtlcExtend(_) => {
                    Some(FeeParameters::HtlcExtend(HtlcExtendFeeParams {
                        fee: 2 * PRECISION as u64,
                        fee_per_day: 2 * PRECISION as u64,
                    }))
                }
                _ => None,
            };
            new_fee_schedule
                .parameters
            .insert(replaced.unwrap_or_else(|| param.clone()));
        }
        let parameters = fixture.db.get_global_properties().parameters.clone();
        let mut proposal = ProposalCreateOperation::committee_proposal(
            &parameters,
            fixture.head_block_time(),
        );
        proposal.fee_paying_account = TEMP_ACCOUNT;
        proposal.expiration_time = TimePointSec::new(
            fixture.head_block_time().sec_since_epoch()
                + proposal.review_period_seconds.unwrap()
                + 10,
        );
        let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
        cmuop.new_parameters.extensions.value.updatable_htlc_options =
            Some(ProtocolHtlcOptions {
                max_preimage_size: 2048,
                max_timeout_secs: 60 * 60 * 24 * 28,
            });
        cmuop.new_parameters.current_fees = Some(new_fee_schedule);
        proposal.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        cop = proposal.clone();
        fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
        let processed = push_pending(&mut fixture, None, SKIP_ALL).unwrap();
        good_proposal_id = protocol::types::ids::ProposalId::from_object_id(
            object_id_from_result(processed.operation_results[0].clone()).unwrap(),
        )
        .unwrap();
    }

    // Approve the proposal with the committee members' approvals.
    {
        let mut update = ProposalUpdateOperation {
            proposal: good_proposal_id,
            fee_paying_account: TEMP_ACCOUNT,
            ..ProposalUpdateOperation::default()
        };
        for name in ["init0", "init1", "init2", "init3", "init4", "init5", "init6", "init7"] {
            update.active_approvals_to_add.insert(fixture.get_account(name).unwrap());
        }
        fixture.trx.operations = vec![Operation::ProposalUpdate(update)];
        push_pending(&mut fixture, None, SKIP_ALL).unwrap();

        // Account-authority execution: every required active approval is
        // available, matching what `is_authorized_to_execute(db)` checks for
        // account authorities.
        let proposal = fixture
            .db
            .get::<chain_core::proposal::ProposalObject>(good_proposal_id.to_object_id())
            .unwrap();
        // Account-authority execution for this proposal: the required
        // authority is the committee account, and the approvals added satisfy
        // its active authority.
        let committee = fixture.genesis.committee_account;
        check_eq!(
            proposal.required_active_approvals.iter().copied().collect::<Vec<_>>(),
            vec![committee]
        );
        let committee_auth = fixture.account(committee).unwrap().active.clone();
        let mut weight = 0u64;
        for (account, member_weight) in committee_auth.account_auths.iter() {
            if proposal.available_active_approvals.contains(account) {
                weight += u64::from(*member_weight);
            }
        }
        check!(weight >= u64::from(committee_auth.weight_threshold));
    }

    // The parameters did not change immediately.
    check_eq!(
        fixture
            .db
            .get_global_properties()
            .parameters
            .extensions
            .value
            .updatable_htlc_options
            .unwrap()
            .max_preimage_size,
        19200u32
    );

    // Generate blocks until the proposal expires.
    advance(
        &mut fixture,
        TimePointSec::new(cop.expiration_time.sec_since_epoch() + 5),
    );
    check_eq!(
        fixture
            .db
            .get_global_properties()
            .parameters
            .extensions
            .value
            .updatable_htlc_options
            .unwrap()
            .max_preimage_size,
        19200u32
    );

    // Generate blocks until the next maintenance interval.
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    advance(&mut fixture, next_maintenance);
    fixture.generate_block();

    check_eq!(
        fixture
            .db
            .get_global_properties()
            .parameters
            .extensions
            .value
            .updatable_htlc_options
            .unwrap()
            .max_preimage_size,
        2048u32
    );
    let htlc_fee = fixture
        .db
        .get_global_properties()
        .parameters
        .get_current_fees()
        .get::<HtlcCreateFeeParams>()
        .unwrap()
        .fee;
    check_eq!(htlc_fee, 2 * PRECISION as u64);
}

/// `htlc_tests/htlc_before_hardfork`: every HTLC operation is rejected before
/// its hard fork.
#[test]
fn htlc_before_hardfork() {
    let mut fixture = fixture_for("htlc_before_hardfork", "htlc_tests");
    actors!(fixture, alice, bob);
    let init_balance = 100000i64;
    fixture.transfer(AccountId::default(), alice.id, core(init_balance)).unwrap();

    let pre_image = random_preimage("htlc_before_hardfork", 256);
    fixture.generate_block();
    fixture.trx_clear();

    // Alice tries to put a contract on the blockchain.
    let create_operation = HtlcCreateOperation {
        amount: core(10000),
        to: bob.id,
        claim_period_seconds: 60,
        preimage_hash: sha256_hash(&pre_image),
        preimage_size: 256,
        from: alice.id,
        ..HtlcCreateOperation::default()
    };
    fixture.trx.operations = vec![Operation::HtlcCreate(create_operation.clone())];
    require_throw!(push_pending(
        &mut fixture,
        Some(&alice.private_key.clone()),
        SKIP_ALL
    ));

    // Propose htlc_create.
    {
        let mut proposal = ProposalCreateOperation {
            expiration_time: TimePointSec::new(
                fixture.head_block_time().sec_since_epoch() + 60,
            ),
            fee_paying_account: alice.id,
            proposed_ops: vec![OpWrapper {
                op: Operation::HtlcCreate(create_operation),
            }],
            ..ProposalCreateOperation::default()
        };
        let _ = &mut proposal;
        fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
        require_throw!(push_pending(&mut fixture, None, SKIP_ALL));
    }

    // Propose htlc_redeem.
    {
        let redeem = HtlcRedeemOperation {
            redeemer: bob.id,
            htlc_id: HtlcId::default(),
            preimage: protocol::ops::common::CharVector::from_bytes(b"Arglebargle".to_vec()),
            ..HtlcRedeemOperation::default()
        };
        let proposal = ProposalCreateOperation {
            expiration_time: TimePointSec::new(
                fixture.head_block_time().sec_since_epoch() + 60,
            ),
            fee_paying_account: alice.id,
            proposed_ops: vec![OpWrapper {
                op: Operation::HtlcRedeem(redeem),
            }],
            ..ProposalCreateOperation::default()
        };
        fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
        require_throw!(push_pending(&mut fixture, None, SKIP_ALL));
    }

    // Propose htlc_extend.
    {
        let extend = HtlcExtendOperation {
            htlc_id: HtlcId::default(),
            seconds_to_add: 100,
            update_issuer: alice.id,
            ..HtlcExtendOperation::default()
        };
        let proposal = ProposalCreateOperation {
            expiration_time: TimePointSec::new(
                fixture.head_block_time().sec_since_epoch() + 60,
            ),
            fee_paying_account: alice.id,
            proposed_ops: vec![OpWrapper {
                op: Operation::HtlcExtend(extend),
            }],
            ..ProposalCreateOperation::default()
        };
        fixture.trx.operations = vec![Operation::ProposalCreate(proposal)];
        require_throw!(push_pending(&mut fixture, None, SKIP_ALL));
    }
}

/// `htlc_tests/fee_calculations`.
#[test]
fn fee_calculations() {
    let _fixture = fixture_for("fee_calculations", "htlc_tests");
    // Create.
    {
        let create_fee = HtlcCreateFeeParams {
            fee: 2,
            fee_per_day: 2,
        };
        let mut create = HtlcCreateOperation::default();
        // No days.
        create.claim_period_seconds = 0;
        check_eq!(create.calculate_fee(&create_fee, 2).unwrap().get(), 2);
        // Exactly 1 day.
        create.claim_period_seconds = 60 * 60 * 24;
        check_eq!(create.calculate_fee(&create_fee, 2).unwrap().get(), 4);
        // A tad over a day.
        create.claim_period_seconds += 1;
        check_eq!(create.calculate_fee(&create_fee, 2).unwrap().get(), 6);
    }
    // Redeem.
    {
        let redeem_fee = HtlcRedeemFeeParams {
            fee_per_kb: 2,
            fee: 2,
        };
        let mut redeem = HtlcRedeemOperation::default();
        // No preimage.
        redeem.preimage = protocol::ops::common::CharVector::from_bytes(Vec::new());
        check_eq!(redeem.calculate_fee(&redeem_fee).unwrap().get(), 2);
        // Exactly 1KB.
        redeem.preimage = protocol::ops::common::CharVector::from_bytes(vec![b'a'; 1024]);
        check_eq!(redeem.calculate_fee(&redeem_fee).unwrap().get(), 4);
        // Just 1 byte over 1KB.
        redeem.preimage = protocol::ops::common::CharVector::from_bytes(vec![b'a'; 1025]);
        check_eq!(redeem.calculate_fee(&redeem_fee).unwrap().get(), 6);
    }
    // Extend.
    {
        let extend_fee = HtlcExtendFeeParams {
            fee: 2,
            fee_per_day: 2,
        };
        let mut extend = HtlcExtendOperation::default();
        // No days.
        extend.seconds_to_add = 0;
        check_eq!(extend.calculate_fee(&extend_fee).unwrap().get(), 2);
        // Exactly 1 day.
        extend.seconds_to_add = 60 * 60 * 24;
        check_eq!(extend.calculate_fee(&extend_fee).unwrap().get(), 4);
        // 1 day and 1 second.
        extend.seconds_to_add += 1;
        check_eq!(extend.calculate_fee(&extend_fee).unwrap().get(), 6);
    }
}

/// `htlc_tests/htlc_blacklist`.
#[test]
fn htlc_blacklist() {
    use protocol::auth::account::{AccountListing, AccountWhitelistOperation};

    let mut fixture = fixture_for("htlc_blacklist", "htlc_tests");
    actors!(fixture, nathan, alice, bob);
    fixture.upgrade_to_lifetime_member(nathan.id).unwrap();

    // Create a UIA with a whitelist.
    let uia_id = crate::helpers::create_uia(
        &mut fixture,
        "NATHANCOIN",
        nathan.id,
        IssuerPermissions::WHITE_LIST,
    )
    .unwrap();
    // Make a whitelist authority.
    {
        let mut uop = AssetUpdateOperation {
            issuer: nathan.id,
            asset_to_update: uia_id,
            new_options: fixture.asset(uia_id).unwrap().options.clone(),
            ..AssetUpdateOperation::default()
        };
        uop.new_options.blacklist_authorities.insert(nathan.id);
        uop.fee = fee_for(&fixture, &uop);
        fixture.trx.operations = vec![Operation::AssetUpdate(uop)];
        push_pending(&mut fixture, None, SKIP_ALL).unwrap();
    }

    let init_balance = 100 * PRECISION;
    fixture.fund(alice.id, core(init_balance)).unwrap();
    fixture.fund(bob.id, core(init_balance)).unwrap();

    advance_past_htlc_first_hardfork(&mut fixture);

    // Blacklist Bob.
    {
        let mut op = AccountWhitelistOperation {
            authorizing_account: nathan.id,
            account_to_list: bob.id,
            new_listing: AccountListing::BlackListed as u8,
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations = vec![Operation::AccountWhitelist(op)];
        fixture.set_fees();
        push_pending(&mut fixture, Some(&nathan.private_key.clone()), SKIP_ALL).unwrap();
        fixture.generate_block();
    }

    fixture
        .issue_uia(alice.id, Asset::new(init_balance, uia_id))
        .unwrap();

    let preimage_size = 256u16;
    let pre_image = random_preimage("htlc_blacklist", preimage_size as usize);

    // Bob is blacklisted, so the contract fails.
    let mut create_operation = HtlcCreateOperation {
        amount: Asset::new(20 * PRECISION, uia_id),
        to: bob.id,
        claim_period_seconds: 86400,
        preimage_hash: sha1_hash(&pre_image),
        preimage_size,
        from: alice.id,
        ..HtlcCreateOperation::default()
    };
    create_operation.fee = fee_for(&fixture, &create_operation);
    let (result, _) = push_op(
        &mut fixture,
        Operation::HtlcCreate(create_operation.clone()),
        Some(&alice.private_key.clone()),
        SKIP_ALL,
    );
    require_throw!(result);

    // Unblacklist Bob.
    {
        let mut op = AccountWhitelistOperation {
            authorizing_account: nathan.id,
            account_to_list: bob.id,
            new_listing: AccountListing::NoListing as u8,
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations = vec![Operation::AccountWhitelist(op)];
        fixture.set_fees();
        push_pending(&mut fixture, Some(&nathan.private_key.clone()), SKIP_ALL).unwrap();
        fixture.generate_block();
    }

    // Now the contract works.
    let mut create_operation = HtlcCreateOperation {
        amount: Asset::new(20 * PRECISION, uia_id),
        to: bob.id,
        claim_period_seconds: 86400,
        preimage_hash: sha1_hash(&pre_image),
        preimage_size,
        from: alice.id,
        ..HtlcCreateOperation::default()
    };
    create_operation.fee = fee_for(&fixture, &create_operation);
    let (processed, _) = push_op(
        &mut fixture,
        Operation::HtlcCreate(create_operation),
        Some(&alice.private_key.clone()),
        SKIP_ALL,
    );
    fixture.generate_block();
    let alice_htlc_id = HtlcId::from_object_id(
        object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
    )
    .unwrap();

    // Blacklist Bob again.
    {
        let mut op = AccountWhitelistOperation {
            authorizing_account: nathan.id,
            account_to_list: bob.id,
            new_listing: AccountListing::BlackListed as u8,
            ..AccountWhitelistOperation::default()
        };
        fixture.trx.operations = vec![Operation::AccountWhitelist(op)];
        fixture.set_fees();
        push_pending(&mut fixture, Some(&nathan.private_key.clone()), SKIP_ALL).unwrap();
        fixture.generate_block();
    }

    // Bob can redeem even though he's blacklisted.
    let mut redeem = HtlcRedeemOperation {
        redeemer: bob.id,
        htlc_id: alice_htlc_id,
        preimage: protocol::ops::common::CharVector::from_bytes(pre_image.clone()),
        ..HtlcRedeemOperation::default()
    };
    redeem.fee = fee_for(&fixture, &redeem);
    push_op(
        &mut fixture,
        Operation::HtlcRedeem(redeem),
        Some(&bob.private_key.clone()),
        SKIP_ALL,
    )
    .0
    .unwrap();
    fixture.generate_block();
}

/// `htlc_tests/htlc_database_api`.
#[test]
fn htlc_database_api() {
    let mut app_fixture = crate::helpers::AppFixture::for_test("htlc_database_api", "htlc_tests");
    let fixture = &mut app_fixture.fixture;

    actors!(*fixture, alice, bob, carl, dan);
    let init_balance = 100 * PRECISION;
    fixture.transfer(AccountId::default(), alice.id, core(init_balance)).unwrap();

    advance(fixture, hardfork_core_1468_time());
    set_htlc_committee_parameters(fixture);

    let preimage_size = 256u16;
    let pre_image = random_preimage("htlc_database_api", preimage_size as usize);

    fixture.generate_block();
    fixture.set_expiration();
    fixture.trx_clear();

    let mut htlc_ids = Vec::new();
    for (target, name) in [(bob.id, "Bob"), (carl.id, "Carl"), (dan.id, "Dan")] {
        let _ = name;
        let mut create_operation = HtlcCreateOperation {
            amount: core(3 * PRECISION),
            to: target,
            claim_period_seconds: 60,
            preimage_hash: sha256_hash(&pre_image),
            preimage_size,
            from: alice.id,
            ..HtlcCreateOperation::default()
        };
        create_operation.fee = fee_for(fixture, &create_operation);
        let (processed, _) = push_op(
            fixture,
            Operation::HtlcCreate(create_operation),
            Some(&alice.private_key.clone()),
            SKIP_ALL,
        );
        fixture.generate_block();
        htlc_ids.push(HtlcId::from_object_id(
            object_id_from_result(processed.unwrap().operation_results[0].clone()).unwrap(),
        )
        .unwrap());
        fixture.set_expiration();
    }

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);

        let htlc = db_api.get_htlc(htlc_ids[0], None).unwrap().unwrap();
        check_eq!(htlc.base.id.instance(), 0);
        check_eq!(htlc.transfer.from.instance, 16);
        check_eq!(htlc.transfer.to.instance, 17);

        let htlc = db_api.get_htlc(htlc_ids[1], None).unwrap().unwrap();
        check_eq!(htlc.base.id.instance(), 1);
        check_eq!(htlc.transfer.from.instance, 16);
        check_eq!(htlc.transfer.to.instance, 18);

        let htlc = db_api.get_htlc(htlc_ids[2], None).unwrap().unwrap();
        check_eq!(htlc.base.id.instance(), 2);
        check_eq!(htlc.transfer.from.instance, 16);
        check_eq!(htlc.transfer.to.instance, 19);

        let mut htlcs_alice = db_api
            .get_htlc_by_from("alice", HtlcId::new(0).unwrap(), 100)
            .unwrap();
        check_eq!(htlcs_alice.len(), 3usize);
        check_eq!(htlcs_alice[0].base.id.instance(), 0);
        check_eq!(htlcs_alice[1].base.id.instance(), 1);
        check_eq!(htlcs_alice[2].base.id.instance(), 2);

        htlcs_alice = db_api
            .get_htlc_by_from("alice", HtlcId::new(1).unwrap(), 1)
            .unwrap();
        check_eq!(htlcs_alice.len(), 1usize);
        check_eq!(htlcs_alice[0].base.id.instance(), 1);

        htlcs_alice = db_api
            .get_htlc_by_from("alice", HtlcId::new(1).unwrap(), 2)
            .unwrap();
        check_eq!(htlcs_alice.len(), 2usize);
        check_eq!(htlcs_alice[0].base.id.instance(), 1);
        check_eq!(htlcs_alice[1].base.id.instance(), 2);

        let htlcs_bob = db_api
            .get_htlc_by_to("bob", HtlcId::new(0).unwrap(), 100)
            .unwrap();
        check_eq!(htlcs_bob.len(), 1usize);
        check_eq!(htlcs_bob[0].base.id.instance(), 0);

        let htlcs_carl = db_api
            .get_htlc_by_to("carl", HtlcId::new(0).unwrap(), 100)
            .unwrap();
        check_eq!(htlcs_carl.len(), 1usize);
        check_eq!(htlcs_carl[0].base.id.instance(), 1);

        let htlcs_dan = db_api
            .get_htlc_by_to("dan", HtlcId::new(0).unwrap(), 100)
            .unwrap();
        check_eq!(htlcs_dan.len(), 1usize);
        check_eq!(htlcs_dan[0].base.id.instance(), 2);

        let full = db_api
            .get_full_accounts(&["alice".to_string()], Some(false))
            .unwrap();
        check_eq!(full.get("alice").unwrap().htlcs_from.len(), 3usize);

        let full = db_api
            .get_full_accounts(&["bob".to_string()], Some(false))
            .unwrap();
        check_eq!(full.get("bob").unwrap().htlcs_to.len(), 1usize);

        let list = db_api.list_htlcs(HtlcId::new(0).unwrap(), 1).unwrap();
        check_eq!(list.len(), 1usize);
        check_eq!(list[0].base.id.instance(), 0);

        let list = db_api.list_htlcs(HtlcId::new(1).unwrap(), 1).unwrap();
        check_eq!(list.len(), 1usize);
        check_eq!(list[0].base.id.instance(), 1);

        let list = db_api.list_htlcs(HtlcId::new(2).unwrap(), 1).unwrap();
        check_eq!(list.len(), 1usize);
        check_eq!(list[0].base.id.instance(), 2);

        let list = db_api.list_htlcs(HtlcId::new(1).unwrap(), 2).unwrap();
        check_eq!(list.len(), 2usize);
        check_eq!(list[0].base.id.instance(), 1);
        check_eq!(list[1].base.id.instance(), 2);

        let list = db_api.list_htlcs(HtlcId::new(1).unwrap(), 3).unwrap();
        check_eq!(list.len(), 2usize);
        check_eq!(list[0].base.id.instance(), 1);
        check_eq!(list[1].base.id.instance(), 2);

        let list = db_api.list_htlcs(HtlcId::new(0).unwrap(), 100).unwrap();
        check_eq!(list.len(), 3usize);
        check_eq!(list[0].base.id.instance(), 0);
        check_eq!(list[1].base.id.instance(), 1);
        check_eq!(list[2].base.id.instance(), 2);

        let list = db_api.list_htlcs(HtlcId::new(10).unwrap(), 100).unwrap();
        check_eq!(list.len(), 0usize);
    });
}
