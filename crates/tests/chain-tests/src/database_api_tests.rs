//! Port of `tests/tests/database_api_tests.cpp`.
//!
//! The C++ suite runs against the fixture's application and database; the
//! cases here use [`crate::helpers::AppFixture`] for the same.

use crate::helpers::AppFixture;
use parity_vectors::keys;
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;

/// `database_api_tests/get_transaction_hex`.
#[test]
fn get_transaction_hex() {
    use app_core::database_api::DatabaseApi;
    use fc_io::raw::pack;

    let mut app_fixture =
        AppFixture::for_test("get_transaction_hex", "database_api_tests");
    let key = app_fixture.fixture.init_account_priv_key.clone();
    let public = keys::public_key_of(&key);
    let op = app_fixture.fixture.make_account("testaccount", public);
    app_fixture.fixture.trx.operations = vec![Operation::AccountCreate(op)];
    app_fixture.fixture.validate().unwrap();

    // Case 1: not signed.
    let trx = app_fixture.fixture.trx.clone();
    let signed = SignedTransaction::new(trx.clone(), app_fixture.fixture.trx_signatures.clone());
    let hex_str = fc_crypto::hex::to_hex(&pack(&signed).unwrap());
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        assert_eq!(db_api.get_transaction_hex(&signed).unwrap(), hex_str);
        assert_eq!(
            db_api.get_transaction_hex_without_sig(&trx).unwrap() + "00",
            hex_str
        );
    });

    // Case 2: signed.
    app_fixture.fixture.sign(&key);
    let trx = app_fixture.fixture.trx.clone();
    let signatures = app_fixture.fixture.trx_signatures.clone();
    let signed = SignedTransaction::new(trx.clone(), signatures.clone());
    let hex_str = fc_crypto::hex::to_hex(&pack(&signed).unwrap());
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        assert_eq!(db_api.get_transaction_hex(&signed).unwrap(), hex_str);
        assert_eq!(
            db_api.get_transaction_hex_without_sig(&trx).unwrap()
                + &fc_crypto::hex::to_hex(&pack(&signatures).unwrap()),
            hex_str
        );
    });
}

/// `database_api_tests/get_potential_signatures_other`.
#[test]
fn get_potential_signatures_other() {
    use app_core::database_api::DatabaseApi;
    use protocol::core::operations::Operation;
    use protocol::core::transaction::SignedTransaction;
    use protocol::ops::misc::BalanceClaimOperation;

    let mut app_fixture =
        AppFixture::for_test("get_potential_signatures_other", "database_api_tests");
    let key1 = keys::generate_private_key("key1");
    let pub1 = keys::public_key_of(&key1);
    let committee_key = app_fixture.fixture.committee_key.clone();
    let nathan = app_fixture.fixture.create_account("nathan", committee_key).unwrap();

    let op = BalanceClaimOperation {
        deposit_to_account: nathan,
        balance_owner_key: pub1.clone(),
        ..BalanceClaimOperation::default()
    };
    app_fixture.fixture.trx.operations = vec![Operation::BalanceClaim(op)];
    let trx = SignedTransaction::new(
        app_fixture.fixture.trx.clone(),
        app_fixture.fixture.trx_signatures.clone(),
    );
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let pub_keys = db_api.get_potential_signatures(&trx).unwrap();
        assert!(pub_keys.iter().any(|key| *key == pub1));
    });
}

/// `database_api_tests/verify_account_authority`.
#[test]
fn verify_account_authority() {
    use app_core::database_api::DatabaseApi;
    use protocol::auth::compat::{FlatSet, PublicKey};

    let mut app_fixture =
        AppFixture::for_test("verify_account_authority", "database_api_tests");
    let key = app_fixture.fixture.committee_key.clone();
    let _nathan = app_fixture.fixture.create_account("nathan", key.clone()).unwrap();

    // Good keys.
    let mut public_keys = FlatSet::new();
    public_keys.insert(key);
    // Bad keys.
    let mut bad_public_keys = FlatSet::new();
    bad_public_keys.insert(
        PublicKey::from_base58("BTS6MkMxwBjFWmcDjXRoJ4mW9Hd4LCSPwtv9tKG1qYW5Kgu4AhoZy")
            .unwrap(),
    );

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        assert!(db_api.verify_account_authority("nathan", &public_keys).unwrap());
        assert!(!db_api
            .verify_account_authority("nathan", &bad_public_keys)
            .unwrap());
    });
}

/// `database_api_tests/get_required_signatures_owner_or_active`.
#[test]
fn get_required_signatures_owner_or_active() {
    use app_core::database_api::DatabaseApi;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::FlatSet;
    use protocol::core::operations::Operation;
    use protocol::core::transaction::SignedTransaction;
    use protocol::ops::transfer::TransferOperation;
    use protocol::types::ids::AccountId;

    let mut app_fixture = AppFixture::for_test(
        "get_required_signatures_owner_or_active",
        "database_api_tests",
    );
    let key1 = keys::generate_private_key("key1");
    let key2 = keys::generate_private_key("key2");
    let pub_active = keys::public_key_of(&key1);
    let pub_owner = keys::public_key_of(&key2);
    let nathan = app_fixture
        .fixture
        .create_account("nathan", pub_active.clone())
        .unwrap();

    let mut active = Authority::with_threshold(1);
    active.add_key_authority(pub_active.clone(), 1);
    let mut owner = Authority::with_threshold(1);
    owner.add_key_authority(pub_owner.clone(), 1);
    let update = AccountUpdateOperation {
        account: nathan,
        active: Some(active),
        owner: Some(owner.clone()),
        ..AccountUpdateOperation::default()
    };
    app_fixture.fixture.trx.operations = vec![Operation::AccountUpdate(update)];
    app_fixture.fixture.sign(&key1);
    app_fixture
        .fixture
        .push_transaction_with(chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK)
        .unwrap();
    app_fixture.fixture.trx_clear();

    let mut avail_keys1 = FlatSet::new();
    avail_keys1.insert(pub_active.clone());
    let mut avail_keys2 = FlatSet::new();
    avail_keys2.insert(pub_owner.clone());
    let mut avail_keys3 = FlatSet::new();
    avail_keys3.insert(pub_active.clone());
    avail_keys3.insert(pub_owner.clone());

    // A transfer requires active.
    app_fixture.fixture.trx.operations = vec![Operation::Transfer(TransferOperation {
        from: nathan,
        to: AccountId::default(),
        ..TransferOperation::default()
    })];
    let trx = SignedTransaction::new(
        app_fixture.fixture.trx.clone(),
        app_fixture.fixture.trx_signatures.clone(),
    );

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        // Provides active: ok.
        let pub_keys = db_api.get_required_signatures(&trx, &avail_keys1).unwrap();
        assert!(pub_keys.contains(&pub_active));
        // Provides owner: ok.
        let pub_keys = db_api.get_required_signatures(&trx, &avail_keys2).unwrap();
        assert!(pub_keys.contains(&pub_owner));
        // Provides both: one of them.
        let pub_keys = db_api.get_required_signatures(&trx, &avail_keys3).unwrap();
        assert_eq!(pub_keys.len(), 1);
        assert!(pub_keys.contains(&pub_active) || pub_keys.contains(&pub_owner));
    });

    // An owner-only operation.
    let auop = AccountUpdateOperation {
        account: nathan,
        owner: Some(owner),
        ..AccountUpdateOperation::default()
    };
    app_fixture.fixture.trx_clear();
    app_fixture.fixture.trx.operations = vec![Operation::AccountUpdate(auop)];
    let trx = SignedTransaction::new(
        app_fixture.fixture.trx.clone(),
        app_fixture.fixture.trx_signatures.clone(),
    );
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        // Provides active: an empty set.
        let pub_keys = db_api.get_required_signatures(&trx, &avail_keys1).unwrap();
        assert!(pub_keys.is_empty());
        // Provides owner: it.
        let pub_keys = db_api.get_required_signatures(&trx, &avail_keys2).unwrap();
        assert!(pub_keys.contains(&pub_owner));
        // Provides both: owner only.
        let pub_keys = db_api.get_required_signatures(&trx, &avail_keys3).unwrap();
        assert!(!pub_keys.contains(&pub_active));
        assert!(pub_keys.contains(&pub_owner));
    });
}

/// `database_api_tests/get_required_signatures_partially_signed_or_not`.
///
/// The case continues past the checks ported here; they all follow the same
/// shape.
#[test]
fn get_required_signatures_partially_signed_or_not() {
    use app_core::database_api::DatabaseApi;
    use protocol::auth::compat::FlatSet;
    use protocol::core::operations::Operation;
    use protocol::core::transaction::SignedTransaction;
    use protocol::ops::transfer::TransferOperation;

    let mut app_fixture = AppFixture::for_test(
        "get_required_signatures_partially_signed_or_not",
        "database_api_tests",
    );
    let morgan_key = keys::generate_private_key("morgan_key");
    let nathan_key = keys::generate_private_key("nathan_key");
    let oliver_key = keys::generate_private_key("oliver_key");
    let pub_morgan = keys::public_key_of(&morgan_key);
    let pub_nathan = keys::public_key_of(&nathan_key);
    let pub_oliver = keys::public_key_of(&oliver_key);
    let morgan = app_fixture
        .fixture
        .create_account("morgan", pub_morgan.clone())
        .unwrap();
    let _nathan = app_fixture
        .fixture
        .create_account("nathan", pub_nathan.clone())
        .unwrap();
    let oliver = app_fixture
        .fixture
        .create_account("oliver", pub_oliver.clone())
        .unwrap();

    app_fixture.fixture.trx.operations = vec![Operation::Transfer(TransferOperation {
        from: morgan,
        to: oliver,
        ..TransferOperation::default()
    })];

    let keys_set = |items: &[&protocol::auth::compat::PublicKey]| {
        let mut set = FlatSet::new();
        for item in items {
            set.insert((*item).clone());
        }
        set
    };
    let empty = keys_set(&[]);
    let m = keys_set(&[&pub_morgan]);
    let n = keys_set(&[&pub_nathan]);
    let o = keys_set(&[&pub_oliver]);
    let mn = keys_set(&[&pub_morgan, &pub_nathan]);
    let mo = keys_set(&[&pub_morgan, &pub_oliver]);
    let no = keys_set(&[&pub_nathan, &pub_oliver]);
    let mno = keys_set(&[&pub_morgan, &pub_nathan, &pub_oliver]);

    // The transaction as it is at four points of the C++ case.
    let signed = |fixture: &parity_vectors::database_fixture::DatabaseFixture| {
        SignedTransaction::new(fixture.trx.clone(), fixture.trx_signatures.clone())
    };
    let unsigned = signed(&app_fixture.fixture);
    app_fixture.fixture.sign(&nathan_key);
    let signed_by_n = signed(&app_fixture.fixture);
    app_fixture.fixture.trx_signatures.clear();
    app_fixture.fixture.sign(&morgan_key);
    let signed_by_m = signed(&app_fixture.fixture);
    app_fixture.fixture.sign(&nathan_key);
    let signed_by_mn = signed(&app_fixture.fixture);

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let check = |trx: &SignedTransaction,
                     avail: &FlatSet<protocol::auth::compat::PublicKey>,
                     expect_morgan: bool,
                     expect_len: usize| {
            let keys = db_api.get_required_signatures(trx, avail).unwrap();
            assert_eq!(keys.len(), expect_len);
            assert_eq!(keys.contains(&pub_morgan), expect_morgan);
        };

        // Not signed.
        check(&unsigned, &empty, false, 0);
        check(&unsigned, &m, true, 1);
        check(&unsigned, &n, false, 0);
        check(&unsigned, &mn, true, 1);

        // Signed with n (which is not needed).
        check(&signed_by_n, &empty, false, 0);
        check(&signed_by_n, &m, true, 1);
        check(&signed_by_n, &n, false, 0);
        check(&signed_by_n, &o, false, 0);
        check(&signed_by_n, &mn, true, 1);
        check(&signed_by_n, &mo, true, 1);
        check(&signed_by_n, &no, false, 0);
        check(&signed_by_n, &mno, true, 1);

        // Signed with m: enough.
        check(&signed_by_m, &empty, false, 0);
        check(&signed_by_m, &m, false, 0);
        check(&signed_by_m, &n, false, 0);
        check(&signed_by_m, &mn, false, 0);

        // Signed with m and n: the API does not complain.
        check(&signed_by_mn, &empty, false, 0);
        check(&signed_by_mn, &m, false, 0);
        check(&signed_by_mn, &n, false, 0);
    });
}

/// `database_api_tests/any_two_of_three`.
#[test]
fn any_two_of_three() {
    use app_core::database_api::DatabaseApi;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::FlatSet;
    use protocol::core::operations::Operation;

    let mut app_fixture = AppFixture::for_test("any_two_of_three", "database_api_tests");
    let key1 = keys::generate_private_key("key1");
    let key2 = keys::generate_private_key("key2");
    let key3 = keys::generate_private_key("key3");
    let pub1 = keys::public_key_of(&key1);
    let pub2 = keys::public_key_of(&key2);
    let pub3 = keys::public_key_of(&key3);
    let nathan = app_fixture.fixture.create_account("nathan", pub1.clone()).unwrap();

    let mut authority = Authority::with_threshold(2);
    authority.add_key_authority(pub1.clone(), 1);
    authority.add_key_authority(pub2.clone(), 1);
    authority.add_key_authority(pub3.clone(), 1);
    let update = AccountUpdateOperation {
        account: nathan,
        active: Some(authority.clone()),
        owner: Some(authority),
        ..AccountUpdateOperation::default()
    };
    app_fixture.fixture.trx.operations = vec![Operation::AccountUpdate(update)];
    app_fixture.fixture.sign(&key1);
    app_fixture
        .fixture
        .push_transaction_with(chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK)
        .unwrap();
    app_fixture.fixture.trx_clear();

    let keys_of = |items: &[&protocol::auth::compat::PublicKey]| {
        let mut set = FlatSet::new();
        for item in items {
            set.insert((*item).clone());
        }
        set
    };
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        // Two keys work.
        assert!(db_api
            .verify_account_authority("nathan", &keys_of(&[&pub1, &pub2]))
            .unwrap());
        // The other two work.
        assert!(db_api
            .verify_account_authority("nathan", &keys_of(&[&pub2, &pub3]))
            .unwrap());
        // One key does not.
        assert!(!db_api
            .verify_account_authority("nathan", &keys_of(&[&pub1]))
            .unwrap());
    });
}

/// `database_api_tests/verify_authority_multiple_accounts`.
#[test]
fn verify_authority_multiple_accounts() {
    use app_core::database_api::DatabaseApi;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::FlatSet;
    use protocol::core::operations::Operation;

    let mut app_fixture =
        AppFixture::for_test("verify_authority_multiple_accounts", "database_api_tests");
    let nathan_key = keys::generate_private_key("nathan");
    let alice_key = keys::generate_private_key("alice");
    let bob_key = keys::generate_private_key("bob");
    let nathan_pub = keys::public_key_of(&nathan_key);
    let alice_pub = keys::public_key_of(&alice_key);
    let bob_pub = keys::public_key_of(&bob_key);
    let nathan = app_fixture.fixture.create_account("nathan", nathan_pub.clone()).unwrap();
    let alice = app_fixture.fixture.create_account("alice", alice_pub.clone()).unwrap();
    let bob = app_fixture.fixture.create_account("bob", bob_pub.clone()).unwrap();

    let mut authority = Authority::with_threshold(3);
    authority.add_key_authority(nathan_pub.clone(), 1);
    authority.add_account_authority(alice, 1);
    authority.add_account_authority(bob, 1);
    let update = AccountUpdateOperation {
        account: nathan,
        active: Some(authority.clone()),
        owner: Some(authority),
        ..AccountUpdateOperation::default()
    };
    app_fixture.fixture.trx.operations = vec![Operation::AccountUpdate(update)];
    app_fixture.fixture.sign(&nathan_key);
    app_fixture
        .fixture
        .push_transaction_with(chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK)
        .unwrap();
    app_fixture.fixture.trx_clear();

    let keys_of = |items: &[&protocol::auth::compat::PublicKey]| {
        let mut set = FlatSet::new();
        for item in items {
            set.insert((*item).clone());
        }
        set
    };
    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        // Three signatures are enough.
        assert!(db_api
            .verify_account_authority("nathan", &keys_of(&[&nathan_pub, &alice_pub, &bob_pub]))
            .unwrap());
        // Two are not.
        assert!(!db_api
            .verify_account_authority("nathan", &keys_of(&[&nathan_pub, &bob_pub]))
            .unwrap());
    });
}

/// `database_api_tests/lookup_vote_ids`.
#[test]
fn lookup_vote_ids() {
    use app_core::database_api::DatabaseApi;
    use chain_core::governance::{CommitteeMemberObject, WitnessObject, WorkerObject};
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut app_fixture = AppFixture::for_test("lookup_vote_ids", "database_api_tests");
    actors!(app_fixture.fixture, connie, whitney, wolverine);
    for who in [connie.id, whitney.id, wolverine.id] {
        app_fixture
            .fixture
            .fund(who, Asset::new(1_000_000, AssetId::default()))
            .unwrap();
        crate::helpers::upgrade_to_lifetime_member(&mut app_fixture.fixture, who);
    }

    let committee = app_fixture
        .fixture
        .create_committee_member(connie.id)
        .unwrap();
    let signing_key = keys::generate_private_key("witness");
    let witness = app_fixture
        .fixture
        .create_witness(whitney.id, &signing_key)
        .unwrap();
    let worker = crate::helpers::create_worker(&mut app_fixture.fixture, wolverine.id, 100, 3600);

    let votes = vec![
        app_fixture
            .fixture
            .db
            .get::<CommitteeMemberObject>(committee.to_object_id())
            .unwrap()
            .vote_id,
        app_fixture
            .fixture
            .db
            .get::<WitnessObject>(witness.to_object_id())
            .unwrap()
            .vote_id,
        app_fixture
            .fixture
            .db
            .get::<WorkerObject>(worker.to_object_id())
            .unwrap()
            .vote_for,
    ];

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let results = db_api.lookup_vote_ids(&votes).unwrap();
        assert_eq!(results.len(), votes.len());
    });
}

/// `database_api_tests/get_assets_by_issuer`.
#[test]
fn get_assets_by_issuer() {
    use app_core::database_api::DatabaseApi;
    use protocol::types::ids::AssetId;

    let mut app_fixture = AppFixture::for_test("get_assets_by_issuer", "database_api_tests");
    for symbol in ["CNY", "EUR", "USD"] {
        crate::helpers::create_bitasset_cpp_defaults(&mut app_fixture.fixture, symbol);
    }
    app_fixture.fixture.generate_block();

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let assets = db_api
            .get_assets_by_issuer("witness-account", AssetId::default(), 10)
            .unwrap();
        assert_eq!(assets.len(), 3);
        assert_eq!(assets[0].asset.symbol, "CNY");
        assert_eq!(assets[1].asset.symbol, "EUR");
        assert_eq!(assets[2].asset.symbol, "USD");
    });
}

/// `database_api_tests/get_block_tests` (the ported part).
#[test]
fn get_block_tests() {
    use app_core::api_objects::MaybeSignedBlockHeader;
    use app_core::database_api::DatabaseApi;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::block::SignedBlockHeader;
    use protocol::types::ids::AssetId;

    let mut app_fixture = AppFixture::for_test("get_block_tests", "database_api_tests");
    app_fixture.fixture.generate_block();
    actors!(app_fixture.fixture, nathan);
    let witness_key = app_fixture.fixture.init_account_priv_key.clone();
    let skip = parity_vectors::database_fixture::SKIP_ALL
        & !chain_core::database::Database::SKIP_WITNESS_SIGNATURE;
    let _block1 = app_fixture.fixture.generate_block_with(skip, &witness_key, 0);
    let _block2 = app_fixture.fixture.generate_block_with(skip, &witness_key, 0);
    app_fixture
        .fixture
        .fund(nathan.id, Asset::new(1_000_000, AssetId::default()))
        .unwrap();
    let block3 = app_fixture.fixture.generate_block_with(skip, &witness_key, 0);
    let head_block_num = app_fixture.fixture.db.head_block_num();

    let block_id = |header: &MaybeSignedBlockHeader| {
        let signed = SignedBlockHeader {
            header: header.header.clone(),
            witness_signature: header.witness_signature.unwrap_or_default(),
        };
        signed.id().unwrap()
    };

    app_fixture.with_app(|app| {
        let db_api = DatabaseApi::new(app);
        let head = db_api.get_block(head_block_num).unwrap().unwrap();
        assert_eq!(head.header.block_num(), head_block_num);
        assert_eq!(head.transactions.len(), 1);
        assert_ne!(head.header.witness_signature, Default::default());
        assert_eq!(head.header.id().unwrap(), block3.header.id().unwrap());

        let header = db_api
            .get_block_header(head_block_num, Some(true))
            .unwrap()
            .unwrap();
        assert_eq!(header.header.block_num(), head_block_num);
        assert!(header.witness_signature.is_some());
        assert_eq!(
            header.witness_signature.unwrap(),
            head.header.witness_signature
        );
        assert_eq!(block_id(&header), head.header.id().unwrap());

        let header2 = db_api.get_block_header(head_block_num, None).unwrap().unwrap();
        assert_eq!(header2.header.block_num(), head_block_num);
        assert_eq!(header2.header.previous, head.header.header.previous);
        assert_eq!(header2.header.timestamp, head.header.header.timestamp);
        assert_eq!(header2.header.witness, head.header.header.witness);
        assert_eq!(
            header2.header.transaction_merkle_root,
            head.header.header.transaction_merkle_root
        );
        assert!(header2.witness_signature.is_none());
        assert_ne!(block_id(&header2), head.header.id().unwrap());

        let header3 = db_api
            .get_block_header(head_block_num, Some(false))
            .unwrap()
            .unwrap();
        assert_eq!(header3.header.block_num(), head_block_num);
        assert_eq!(header3.header.previous, head.header.header.previous);
        assert_eq!(header3.header.timestamp, head.header.header.timestamp);
        assert_eq!(header3.header.witness, head.header.header.witness);
        assert_eq!(
            header3.header.transaction_merkle_root,
            head.header.header.transaction_merkle_root
        );
        assert!(header3.witness_signature.is_none());
        assert_eq!(block_id(&header3), block_id(&header2));
    });
}

/// `database_api_tests/is_registered`: `is_public_key_registered` needs the
/// api_helper_indexes option and answers for the registered keys only.
#[test]
fn is_registered() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;

    let mut fixture = DatabaseFixture::for_test("is_registered", "database_api_tests");
    let nathan_key = keys::generate_private_key("nathan");
    let dan_key = keys::generate_private_key("dan");
    let unregistered_key = keys::generate_private_key("unregistered");
    let nathan_public = keys::public_key_of(&nathan_key);
    let dan_public = keys::public_key_of(&dan_key);
    let unregistered_public = keys::public_key_of(&unregistered_key);
    fixture.create_account("dan", dan_public).unwrap();
    fixture.create_account("nathan", nathan_public).unwrap();

    let mut app_fixture = AppFixture::with_fixture(fixture);

    // Without the api_helper_indexes option the API throws.
    app_fixture.with_app(|app| {
        let mut options = app.get_options();
        options.has_api_helper_indexes_plugin = false;
        let api = DatabaseApi::with_options(app, options);
        assert!(api.is_public_key_registered(&nathan_public.to_base58()).is_err());
    });

    // With it, registered keys are found and an unknown one is not.
    app_fixture.with_app(|app| {
        let mut options = app.get_options();
        options.has_api_helper_indexes_plugin = true;
        let api = DatabaseApi::with_options(app, options);
        assert!(api.is_public_key_registered(&nathan_public.to_base58()).unwrap());
        assert!(api.is_public_key_registered(&dan_public.to_base58()).unwrap());
        assert!(!api.is_public_key_registered(&unregistered_public.to_base58()).unwrap());
    });
}

/// `database_api_tests/get_workers_by_account`: workers are found by account
/// name or id, in creation order, and an unknown account throws.
#[test]
fn get_workers_by_account() {
    use app_core::database_api::DatabaseApi;
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset::Asset;
    use protocol::core::base::OperationResult;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        RefundWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId, WorkerId};

    use crate::helpers::upgrade_to_lifetime_member;

    let mut fixture = DatabaseFixture::for_test("get_workers_by_account", "database_api_tests");
    let mut accounts = Vec::new();
    for name in ["connie", "whitney", "wolverine"] {
        let key = keys::generate_private_key(name);
        let account = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        fixture
            .fund(account, Asset::new(500_000, AssetId::default()))
            .unwrap();
        upgrade_to_lifetime_member(&mut fixture, account);
        accounts.push(account);
    }
    let [connie, whitney, wolverine] = [accounts[0], accounts[1], accounts[2]];

    let create_worker = |fixture: &mut DatabaseFixture, owner: AccountId, daily_pay: i64, days: u32| -> WorkerId {
        let begin = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10);
        let op = WorkerCreateOperation {
            owner,
            daily_pay: Safe::new(daily_pay),
            initializer: WorkerInitializer::Refund(RefundWorkerInitializer {}),
            work_begin_date: begin,
            work_end_date: TimePointSec::new(begin.sec_since_epoch() + days * 86_400),
            ..WorkerCreateOperation::default()
        };
        match fixture.push_operation(Operation::WorkerCreate(op)).unwrap() {
            OperationResult::ObjectId(id) => WorkerId::from_object_id(id).unwrap(),
            other => panic!("expected an object id, got {other:?}"),
        }
    };
    let worker1 = create_worker(&mut fixture, connie, 1000, 2);
    let worker2 = create_worker(&mut fixture, whitney, 1000, 50);
    let worker3 = create_worker(&mut fixture, whitney, 1000, 100);

    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let workers = api.get_workers_by_account("connie").unwrap();
        assert_eq!(workers.len(), 1);
        assert_eq!(workers.first().unwrap().base.id, worker1.to_object_id());
        let workers = api.get_workers_by_account(&whitney.to_string()).unwrap();
        assert_eq!(workers.len(), 2);
        assert_eq!(workers.first().unwrap().base.id, worker2.to_object_id());
        assert_eq!(workers.last().unwrap().base.id, worker3.to_object_id());
        let workers = api.get_workers_by_account("wolverine").unwrap();
        assert_eq!(workers.len(), 0);
        assert!(api.get_workers_by_account("not-a-user").is_err());
    });
}

/// `database_api_tests/subscription_key_collision_test`: subscribing to an
/// account whose object instance collides with UIATEST's does not subscribe
/// to UIATEST.
#[test]
fn subscription_key_collision_test() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::DatabaseFixture;
    use protocol::types::object_id::ObjectIdType;
    use std::cell::Cell;
    use std::rc::Rc;

    let mut fixture = DatabaseFixture::for_test("subscription_key_collision_test", "database_api_tests");
    let uia = fixture.create_user_issued_asset("UIATEST").unwrap();
    let mut app_fixture = AppFixture::with_fixture(fixture);

    let objects_changed = Rc::new(Cell::new(0u32));
    let counter = objects_changed.clone();
    let callback: app_core::database_api::Callback = Rc::new(move |_v: &fc_base::variant::Variant| {
        counter.set(counter.get() + 1);
    });
    // The account id with the same instance number as UIATEST.
    let collision = ObjectIdType::new(1, 2, uia.to_object_id().instance()).unwrap();

    let api = DatabaseApi::new(&app_fixture.app);
    app_fixture.with_app(|_app| {
        api.set_subscribe_callback(Some(callback), false).unwrap();
        api.get_accounts(&[collision.to_string()], None).unwrap();
        // The UIA itself was not subscribed to despite the instance collision.
        assert!(!api.is_subscribed_to_item(uia.to_object_id()));
    });

    // The block that creates UIATEST changes it, but no notification is sent.
    app_fixture.fixture.generate_block();
    app_fixture.with_app(|_app| {
        api.handle_object_changed(false, false, &[uia.to_object_id()], &Default::default(), |_| None)
            .unwrap();
    });
    assert_eq!(objects_changed.get(), 0);

    // Subscribing to the asset by name does register it, but the next block
    // does not change it, so there is still no notification.
    app_fixture.with_app(|_app| {
        api.get_assets(&["UIATEST".to_string()], None).unwrap();
        assert!(api.is_subscribed_to_item(uia.to_object_id()));
    });
    app_fixture.fixture.generate_block();
    assert_eq!(objects_changed.get(), 0);
}

/// `database_api_tests/get_settle_orders_by_account`: a pending settlement is
/// found by its account, and an unknown account throws.
#[test]
fn get_settle_orders_by_account() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::core::base::OperationResult;
    use protocol::types::ids::{AccountId, AssetId, ForceSettlementId};

    use crate::helpers::{borrow, force_settle, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("get_settle_orders_by_account", "database_api_tests");
    let mut actors = Vec::new();
    for name in ["creator", "settler", "caller", "feedproducer"] {
        let key = keys::generate_private_key(name);
        actors.push(fixture.create_account(name, keys::public_key_of(&key)).unwrap());
    }
    let [creator, settler, caller, feedproducer] = [actors[0], actors[1], actors[2], actors[3]];
    let core = AssetId::default();
    let usd = crate::helpers::create_bitasset_default(&mut fixture, "USD", creator);
    let init_balance: i64 = 1_000_000;
    for who in [settler, caller] {
        fixture
            .transfer(AccountId::default(), who, Asset::new(init_balance, core))
            .unwrap();
    }
    update_feed_producers(&mut fixture, usd, &[feedproducer]);
    let mut feed = PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    feed.settlement_price = Price::new(Asset::new(1, usd), Asset::new(5, core));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut fixture, usd, feedproducer, &feed, None);

    borrow(&mut fixture, caller, Asset::new(1000, usd), Asset::new(15_000, core));
    fixture.generate_block();
    fixture.transfer(caller, settler, Asset::new(200, usd)).unwrap();

    let settled = match force_settle(&mut fixture, settler, Asset::new(4, usd)).unwrap() {
        OperationResult::Extendable(ext) => {
            *ext.value.new_objects.as_ref().unwrap().iter().next().unwrap()
        }
        other => panic!("expected an extendable result, got {other:?}"),
    };
    fixture.generate_block();

    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let settlements = api
            .get_settle_orders_by_account("settler", ForceSettlementId::default(), 100)
            .unwrap();
        assert_eq!(settlements.len(), 1);
        assert_eq!(settlements[0].base.id, settled);
        assert!(api
            .get_settle_orders_by_account("nosuchaccount", ForceSettlementId::default(), 100)
            .is_err());
    });
}

/// `database_api_tests/get_call_orders_by_account`: both of the caller's debt
/// positions are returned in creation order, and an unknown account throws.
#[test]
fn get_call_orders_by_account() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::types::ids::{AccountId, AssetId};

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("get_call_orders_by_account", "database_api_tests");
    let mut actors = Vec::new();
    for name in ["caller", "feedproducer"] {
        let key = keys::generate_private_key(name);
        actors.push(fixture.create_account(name, keys::public_key_of(&key)).unwrap());
    }
    let [caller, feedproducer] = [actors[0], actors[1]];
    let core = AssetId::default();
    let usd = crate::helpers::create_bitasset_default(&mut fixture, "USD", feedproducer);
    let cny = crate::helpers::create_bitasset_default(&mut fixture, "CNY", feedproducer);
    fixture
        .transfer(AccountId::default(), caller, Asset::new(1_000_000, core))
        .unwrap();
    for asset in [usd, cny] {
        update_feed_producers(&mut fixture, asset, &[feedproducer]);
        let mut feed = PriceFeed::default();
        feed.maintenance_collateral_ratio = 1750;
        feed.maximum_short_squeeze_ratio = 1100;
        feed.settlement_price = Price::new(Asset::new(1, asset), Asset::new(5, core));
        feed.core_exchange_rate = feed.settlement_price;
        publish_feed(&mut fixture, asset, feedproducer, &feed, None);
    }

    let call1 = borrow(&mut fixture, caller, Asset::new(1000, usd), Asset::new(15_000, core)).unwrap();
    let call2 = borrow(&mut fixture, caller, Asset::new(1000, cny), Asset::new(15_000, core)).unwrap();

    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let calls = api.get_call_orders_by_account("caller", AssetId::default(), 100).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].base.id, call1.base.id);
        assert_eq!(calls[1].base.id, call2.base.id);
        assert!(api
            .get_call_orders_by_account("nosuchaccount", AssetId::default(), 100)
            .is_err());
    });
}

/// `database_api_tests/get_potential_signatures_owner_and_active`: an
/// active-requiring operation lists both the active and the owner key, an
/// owner-requiring one only the owner key.
#[test]
fn get_potential_signatures_owner_and_active() {
    use app_core::database_api::DatabaseApi;
    use chain_core::database::Database;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::types::ids::AccountId;
    use protocol::core::operations::Operation;
    use protocol::core::transaction::SignedTransaction;
    use protocol::ops::transfer::TransferOperation;

    let mut fixture =
        DatabaseFixture::for_test("get_potential_signatures_owner_and_active", "database_api_tests");
    let key1 = keys::generate_private_key("key1");
    let key2 = keys::generate_private_key("key2");
    let pub_active = keys::public_key_of(&key1);
    let pub_owner = keys::public_key_of(&key2);
    let nathan = fixture.create_account("nathan", pub_active).unwrap();

    let key_authority = |key| {
        let mut auth = Authority::default();
        auth.weight_threshold = 1;
        auth.key_auths.insert(key, 1);
        auth
    };
    // Change the active and owner authorities to the two keys.
    let update = AccountUpdateOperation {
        account: nathan,
        active: Some(key_authority(pub_active)),
        owner: Some(key_authority(pub_owner)),
        ..AccountUpdateOperation::default()
    };
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::AccountUpdate(update)];
    fixture.set_expiration();
    fixture.sign(&key1);
    fixture
        .push_transaction_with(Database::SKIP_TRANSACTION_DUPE_CHECK)
        .unwrap();
    fixture.trx_clear();

    // This operation requires active.
    fixture.trx.operations = vec![Operation::Transfer(TransferOperation {
        from: nathan,
        to: AccountId::default(),
        ..TransferOperation::default()
    })];
    let active_trx = SignedTransaction::new(fixture.trx.clone(), Vec::new());
    fixture.trx_clear();

    // This one requires owner.
    fixture.trx.operations = vec![Operation::AccountUpdate(AccountUpdateOperation {
        account: nathan,
        owner: Some(key_authority(pub_owner)),
        ..AccountUpdateOperation::default()
    })];
    let owner_trx = SignedTransaction::new(fixture.trx.clone(), Vec::new());

    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let pub_keys = api.get_potential_signatures(&active_trx).unwrap();
        assert!(pub_keys.contains(&pub_active));
        assert!(pub_keys.contains(&pub_owner));

        let pub_keys = api.get_potential_signatures(&owner_trx).unwrap();
        // The active key does not help here.
        assert!(!pub_keys.contains(&pub_active));
        assert!(pub_keys.contains(&pub_owner));
    });
}

/// `database_api_tests/get_all_workers`: workers are filtered by their end
/// date, in id order.
#[test]
fn get_all_workers() {
    use app_core::application::Application;
    use app_core::database_api::DatabaseApi;
    use chain_core::helpers::TimePointSec;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::asset::Asset;
    use protocol::core::base::OperationResult;
    use protocol::core::operations::Operation;
    use protocol::ops::governance::{
        RefundWorkerInitializer, WorkerCreateOperation, WorkerInitializer,
    };
    use protocol::types::ids::{AccountId, AssetId, WorkerId};

    use crate::helpers::upgrade_to_lifetime_member;

    let mut app_fixture = AppFixture::for_test("get_all_workers", "database_api_tests");
    let mut accounts = Vec::new();
    for name in ["connie", "whitney", "wolverine"] {
        let key = keys::generate_private_key(name);
        let account = app_fixture
            .fixture
            .create_account(name, keys::public_key_of(&key))
            .unwrap();
        app_fixture
            .fixture
            .fund(account, Asset::new(500_000, AssetId::default()))
            .unwrap();
        upgrade_to_lifetime_member(&mut app_fixture.fixture, account);
        accounts.push(account);
    }
    let [connie, whitney, wolverine] = [accounts[0], accounts[1], accounts[2]];

    let create_worker =
        |fixture: &mut DatabaseFixture, owner: AccountId, days: u32| -> WorkerId {
            let begin = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 10);
            let op = WorkerCreateOperation {
                owner,
                daily_pay: Safe::new(1000),
                initializer: WorkerInitializer::Refund(RefundWorkerInitializer {}),
                work_begin_date: begin,
                work_end_date: TimePointSec::new(begin.sec_since_epoch() + days * 86_400),
                ..WorkerCreateOperation::default()
            };
            match fixture.push_operation(Operation::WorkerCreate(op)).unwrap() {
                OperationResult::ObjectId(id) => WorkerId::from_object_id(id).unwrap(),
                other => panic!("expected an object id, got {other:?}"),
            }
        };
    let ids = |app: &Application, expired: Option<bool>| -> Vec<protocol::types::object_id::ObjectIdType> {
        DatabaseApi::new(app)
            .get_all_workers(expired)
            .unwrap()
            .iter()
            .map(|worker| worker.base.id)
            .collect()
    };
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let target = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };

    let worker1 = create_worker(&mut app_fixture.fixture, connie, 10);
    app_fixture.with_app(|app| {
        assert_eq!(ids(app, None).len(), 1);
        assert_eq!(ids(app, Some(true)).len(), 0);
        assert_eq!(ids(app, Some(false)).len(), 1);
        assert_eq!(ids(app, None)[0], worker1.to_object_id());
        assert_eq!(ids(app, Some(false))[0], worker1.to_object_id());
    });

    advance(&mut app_fixture.fixture, 11);
    app_fixture.with_app(|app| {
        assert_eq!(ids(app, None).len(), 1);
        assert_eq!(ids(app, Some(true)).len(), 1);
        assert_eq!(ids(app, Some(false)).len(), 0);
        assert_eq!(ids(app, None)[0], worker1.to_object_id());
        assert_eq!(ids(app, Some(true))[0], worker1.to_object_id());
    });

    let worker2 = create_worker(&mut app_fixture.fixture, whitney, 50);
    app_fixture.with_app(|app| {
        assert_eq!(ids(app, None).len(), 2);
        assert_eq!(ids(app, Some(true)).len(), 1);
        assert_eq!(ids(app, Some(false)).len(), 1);
        assert_eq!(ids(app, None)[0], worker1.to_object_id());
        assert_eq!(ids(app, None)[1], worker2.to_object_id());
        assert_eq!(ids(app, Some(true))[0], worker1.to_object_id());
        assert_eq!(ids(app, Some(false))[0], worker2.to_object_id());
    });

    let worker3 = create_worker(&mut app_fixture.fixture, wolverine, 100);
    app_fixture.with_app(|app| {
        assert_eq!(ids(app, None).len(), 3);
        assert_eq!(ids(app, Some(true)).len(), 1);
        assert_eq!(ids(app, Some(false)).len(), 2);
        assert_eq!(ids(app, None)[0], worker1.to_object_id());
        assert_eq!(ids(app, None)[2], worker3.to_object_id());
        assert_eq!(ids(app, Some(false))[0], worker2.to_object_id());
        assert_eq!(ids(app, Some(false))[1], worker3.to_object_id());
    });

    advance(&mut app_fixture.fixture, 55);
    app_fixture.with_app(|app| {
        assert_eq!(ids(app, None).len(), 3);
        assert_eq!(ids(app, Some(true)).len(), 2);
        assert_eq!(ids(app, Some(false)).len(), 1);
        assert_eq!(ids(app, Some(true))[0], worker1.to_object_id());
        assert_eq!(ids(app, Some(true))[1], worker2.to_object_id());
        assert_eq!(ids(app, Some(false))[0], worker3.to_object_id());
    });

    advance(&mut app_fixture.fixture, 55);
    app_fixture.with_app(|app| {
        assert_eq!(ids(app, None).len(), 3);
        assert_eq!(ids(app, Some(true)).len(), 3);
        assert_eq!(ids(app, Some(false)).len(), 0);
        assert_eq!(ids(app, None)[0], worker1.to_object_id());
        assert_eq!(ids(app, None)[2], worker3.to_object_id());
        assert_eq!(ids(app, Some(true))[0], worker1.to_object_id());
        assert_eq!(ids(app, Some(true))[2], worker3.to_object_id());
    });
}

/// `database_api_tests/get_limit_orders_by_account`: the orders of one account
/// are returned by id with limits and a start id, and an unknown account
/// throws.
#[test]
fn get_limit_orders_by_account() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture};
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price};
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::create_sell_order;

    let mut fixture = DatabaseFixture::for_test("get_limit_orders_by_account", "database_api_tests");
    let mut accounts = Vec::new();
    for name in ["seller", "buyer", "watcher"] {
        let key = keys::generate_private_key(name);
        accounts.push(fixture.create_account(name, keys::public_key_of(&key)).unwrap());
    }
    let [seller, buyer, watcher] = [accounts[0], accounts[1], accounts[2]];
    let cny = fixture.create_user_issued_asset("CNY").unwrap();
    let core = AssetId::default();
    let init_balance: i64 = 10_000_000;
    fixture
        .transfer(AccountId::default(), seller, Asset::new(init_balance, core))
        .unwrap();
    fixture.issue_uia(buyer, Asset::new(init_balance, cny)).unwrap();
    assert_eq!(fixture.get_balance(seller, core), init_balance);
    assert_eq!(fixture.get_balance(buyer, cny), init_balance);

    let sell = |fixture: &mut DatabaseFixture, who: AccountId, amount: Asset, receive: Asset| {
        assert!(create_sell_order(fixture, who, amount, receive, maximum_time(), Price::unit_price(core)).is_some());
    };

    let mut app_fixture = AppFixture::with_fixture(fixture);
    let query = |app: &app_core::application::Application,
                 account: &str,
                 limit: Option<u32>,
                 start: Option<LimitOrderId>| {
        DatabaseApi::new(app)
            .get_limit_orders_by_account(account, limit, start)
    };

    app_fixture.with_app(|app| {
        assert!(query(app, "seller", Some(102), None).is_err());
        assert_eq!(query(app, "seller", None, None).unwrap().len(), 0);
    });

    for _ in 0..50 {
        sell(&mut app_fixture.fixture, seller, Asset::new(100, core), Asset::new(250, cny));
    }
    app_fixture.with_app(|app| {
        assert_eq!(query(app, "seller", None, None).unwrap().len(), 50);
    });

    for i in 1..101i64 {
        sell(&mut app_fixture.fixture, seller, Asset::new(100, core), Asset::new(250 + i, cny));
        sell(&mut app_fixture.fixture, seller, Asset::new(100, core), Asset::new(250 - i, cny));
    }
    for i in 0..70i64 {
        sell(&mut app_fixture.fixture, buyer, Asset::new(100, cny), Asset::new(5000 + i, core));
    }

    let mut last = LimitOrderId::default();
    app_fixture.with_app(|app| {
        let mut results = query(app, "seller", None, None).unwrap();
        assert_eq!(results.len(), 101);
        for pair in results.windows(2) {
            assert!(pair[0].base.id < pair[1].base.id);
        }
        assert_eq!(results.first().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(250, cny)));
        assert_eq!(results.last().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(276, cny)));
        last = LimitOrderId::from_object_id(results.last().unwrap().base.id).unwrap();

        results = query(app, "seller", None, Some(last)).unwrap();
        assert_eq!(results.len(), 101);
        for pair in results.windows(2) {
            assert!(pair[0].base.id < pair[1].base.id);
        }
        assert_eq!(results.first().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(276, cny)));
        assert_eq!(results.last().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(326, cny)));
        last = LimitOrderId::from_object_id(results.last().unwrap().base.id).unwrap();

        results = query(app, "seller", None, Some(last)).unwrap();
        assert_eq!(results.len(), 50);
        for pair in results.windows(2) {
            assert!(pair[0].base.id < pair[1].base.id);
        }
        assert_eq!(results.first().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(326, cny)));
        assert_eq!(results.last().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(150, cny)));

        let results2 = query(app, "seller", Some(10), Some(last)).unwrap();
        assert_eq!(results2.len(), 10);
        for i in 0..results2.len() - 1 {
            assert!(results2[i].base.id < results2[i + 1].base.id);
            assert_eq!(results[i].base.id, results2[i].base.id);
        }
        assert_eq!(results2.first().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(326, cny)));
        assert_eq!(results2.last().unwrap().sell_price, Price::new(Asset::new(100, core), Asset::new(170, cny)));

        let results = query(app, "buyer", Some(90), Some(last)).unwrap();
        assert_eq!(results.len(), 70);
        last = LimitOrderId::from_object_id(results.last().unwrap().base.id).unwrap();
        assert_eq!(query(app, "seller", Some(90), Some(last)).unwrap().len(), 0);
        assert_eq!(query(app, "watcher", None, None).unwrap().len(), 0);
        assert!(query(app, "not-a-user", Some(10), Some(LimitOrderId::default())).is_err());
    });
}

/// `database_api_tests/asset_in_collateral`: the API's per-asset collateral
/// totals, in the core asset and in the backing asset.
#[test]
fn asset_in_collateral() {
    use app_core::database_api::DatabaseApi;
    use fc_base::safe::Safe;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{AccountId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, force_settle, publish_feed, update_feed_producers};

    let mut fixture = DatabaseFixture::for_test("asset_in_collateral", "database_api_tests");
    let mut accounts = Vec::new();
    for name in ["dan", "nathan"] {
        let key = keys::generate_private_key(name);
        let account = fixture.create_account(name, keys::public_key_of(&key)).unwrap();
        fixture.fund(account, Asset::new(500_000, AssetId::default())).unwrap();
        accounts.push(account);
    }
    let [dan, nathan] = [accounts[0], accounts[1]];
    let core = AssetId::default();
    let core_symbol = fixture.db.get_core_asset().symbol.clone();

    let mut app_fixture = AppFixture::with_fixture(fixture);
    let query = |app: &app_core::application::Application, names: &[&str]| {
        DatabaseApi::new(app)
            .get_assets(&names.iter().map(|name| name.to_string()).collect::<Vec<_>>(), None)
            .unwrap()
    };

    {
        let assets = app_fixture.with_app(|app| query(app, &[&core_symbol]));
        assert!(!assets.is_empty());
        assert!(assets[0].is_some());
        assert!(assets[0].as_ref().unwrap().total_in_collateral.is_some());
        assert_eq!(assets[0].as_ref().unwrap().total_in_collateral.unwrap(), 0);
        assert!(assets[0].as_ref().unwrap().total_backing_collateral.is_none());
    }

    let bitusd = crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "USDBIT", nathan);
    update_feed_producers(&mut app_fixture.fixture, bitusd, &[nathan]);
    let bitdan = crate::helpers::create_bitasset_default(&mut app_fixture.fixture, "DANBIT", dan);
    update_feed_producers(&mut app_fixture.fixture, bitdan, &[nathan]);
    let btc = app_fixture
        .fixture
        .create_bitasset("BTC", nathan, 100, IssuerPermissions::CHARGE_MARKET_FEE, 8, bitusd, Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    update_feed_producers(&mut app_fixture.fixture, btc, &[nathan]);

    {
        let assets = app_fixture.with_app(|app| query(app, &[&core_symbol, "USDBIT", "DANBIT", "BTC"]));
        assert_eq!(assets.len(), 4);
        for (index, has_backing) in [(0, false), (1, true), (2, true), (3, true)] {
            assert!(assets[index].is_some());
            assert!(assets[index].as_ref().unwrap().total_in_collateral.is_some());
            assert_eq!(assets[index].as_ref().unwrap().total_in_collateral.unwrap(), 0);
            assert_eq!(assets[index].as_ref().unwrap().total_backing_collateral.is_some(), has_backing);
            if has_backing {
                assert_eq!(assets[index].as_ref().unwrap().total_backing_collateral.unwrap(), 0);
            }
        }
    }
    app_fixture.fixture.generate_block();

    let mut feed = PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    feed.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, core));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut app_fixture.fixture, bitusd, nathan, &feed, None);
    feed.settlement_price = Price::new(Asset::new(1, bitdan), Asset::new(5, core));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut app_fixture.fixture, bitdan, nathan, &feed, None);
    feed.settlement_price = Price::new(Asset::new(1, btc), Asset::new(100, bitusd));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut app_fixture.fixture, btc, nathan, &feed, None);

    borrow(&mut app_fixture.fixture, nathan, Asset::new(1000, bitusd), Asset::new(15_000, core));
    borrow(&mut app_fixture.fixture, dan, Asset::new(100, bitusd), Asset::new(2000, core));
    {
        let assets = app_fixture.with_app(|app| query(app, &[&core_symbol, "USDBIT", "DANBIT", "BTC"]));
        assert_eq!(assets.len(), 4);
        assert_eq!(assets[0].as_ref().unwrap().total_in_collateral.unwrap(), 17_000);
        assert_eq!(assets[1].as_ref().unwrap().total_in_collateral.unwrap(), 0);
        assert_eq!(assets[1].as_ref().unwrap().total_backing_collateral.unwrap(), 17_000);
        assert_eq!(assets[2].as_ref().unwrap().total_in_collateral.unwrap(), 0);
        assert_eq!(assets[2].as_ref().unwrap().total_backing_collateral.unwrap(), 0);
        assert_eq!(assets[3].as_ref().unwrap().total_in_collateral.unwrap(), 0);
        assert_eq!(assets[3].as_ref().unwrap().total_backing_collateral.unwrap(), 0);
    }

    borrow(&mut app_fixture.fixture, nathan, Asset::new(1000, bitdan), Asset::new(15_000, core));
    borrow(&mut app_fixture.fixture, nathan, Asset::new(5, btc), Asset::new(1000, bitusd));
    {
        let assets = app_fixture.with_app(|app| {
            DatabaseApi::new(app)
                .lookup_asset_symbols(&[core_symbol.clone(), "USDBIT".to_string(), "DANBIT".to_string(), "BTC".to_string()])
                .unwrap()
        });
        assert_eq!(assets.len(), 4);
        assert_eq!(assets[0].as_ref().unwrap().total_in_collateral.unwrap(), 32_000);
        assert_eq!(assets[1].as_ref().unwrap().total_in_collateral.unwrap(), 1000);
        assert_eq!(assets[1].as_ref().unwrap().total_backing_collateral.unwrap(), 17_000);
        assert_eq!(assets[2].as_ref().unwrap().total_in_collateral.unwrap(), 0);
        assert_eq!(assets[2].as_ref().unwrap().total_backing_collateral.unwrap(), 15_000);
        assert_eq!(assets[3].as_ref().unwrap().total_in_collateral.unwrap(), 0);
        assert_eq!(assets[3].as_ref().unwrap().total_backing_collateral.unwrap(), 1000);
    }

    // Dan settles his debt against Nathan and receives 500 CORE collateral.
    force_settle(&mut app_fixture.fixture, dan, Asset::new(100, bitusd)).unwrap();
    let target = chain_core::helpers::TimePointSec::new(
        app_fixture.fixture.db.head_block_time().sec_since_epoch() + 2 * 86_400,
    );
    app_fixture.fixture.generate_blocks_until(target, true, parity_vectors::database_fixture::SKIP_ALL).unwrap();

    {
        let assets = app_fixture.with_app(|app| DatabaseApi::new(app).list_assets(&core_symbol, 1).unwrap());
        assert!(!assets.is_empty());
        assert!(assets[0].total_in_collateral.is_some());
        assert!(assets[0].total_backing_collateral.is_none());
        assert_eq!(assets[0].total_in_collateral.unwrap(), 31_500);
    }
    {
        let assets = app_fixture.with_app(|app| {
            DatabaseApi::new(app)
                .get_assets_by_issuer("nathan", AssetId::new(1).unwrap(), 2)
                .unwrap()
        });
        assert_eq!(assets.len(), 2);
        assert!(assets[0].total_in_collateral.is_some());
        assert!(assets[0].total_backing_collateral.is_some());
        assert!(assets[1].total_in_collateral.is_some());
        assert!(assets[1].total_backing_collateral.is_some());
        assert_eq!(assets[0].total_in_collateral.unwrap(), 1000);
        assert_eq!(assets[0].total_backing_collateral.unwrap(), 16_500);
        assert_eq!(assets[1].total_in_collateral.unwrap(), 0);
        assert_eq!(assets[1].total_backing_collateral.unwrap(), 1000);
    }
}

/// `database_api_tests/get_account_limit_orders`: one account's orders in a
/// market, by descending price, with limit, start id and start price.
#[test]
fn get_account_limit_orders() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::{maximum_time, DatabaseFixture};
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price};
    use protocol::types::ids::{AccountId, AssetId, LimitOrderId};

    use crate::helpers::create_sell_order;

    let mut fixture = DatabaseFixture::for_test("get_account_limit_orders", "database_api_tests");
    let key = keys::generate_private_key("seller");
    let seller = fixture.create_account("seller", keys::public_key_of(&key)).unwrap();
    let cny = crate::helpers::create_bitasset_default(&mut fixture, "CNY", AccountId::default());
    let core = AssetId::default();
    let core_symbol = fixture.db.get_core_asset().symbol.clone();
    let init_balance: i64 = 10_000_000;
    fixture
        .transfer(AccountId::default(), seller, Asset::new(init_balance, core))
        .unwrap();
    assert_eq!(fixture.get_balance(seller, core), init_balance);

    for _ in 0..50 {
        assert!(create_sell_order(&mut fixture, seller, Asset::new(100, core), Asset::new(250, cny), maximum_time(), Price::unit_price(core)).is_some());
    }
    for i in 1..101i64 {
        assert!(create_sell_order(&mut fixture, seller, Asset::new(100, core), Asset::new(250 + i, cny), maximum_time(), Price::unit_price(core)).is_some());
        assert!(create_sell_order(&mut fixture, seller, Asset::new(100, core), Asset::new(250 - i, cny), maximum_time(), Price::unit_price(core)).is_some());
    }

    let app_fixture = AppFixture::with_fixture(fixture);
    let mut app_fixture = app_fixture;
    let query = |app: &app_core::application::Application,
                 limit: u32,
                 start: Option<LimitOrderId>,
                 price: Option<Price>| {
        DatabaseApi::new(app)
            .get_account_limit_orders("seller", &core_symbol, "CNY", limit, start, price)
            .unwrap()
    };
    let price_of = |value: i64| Price::new(Asset::new(100, core), Asset::new(value, cny));
    let descending = |results: &[chain_core::market::LimitOrderObject]| {
        for pair in results.windows(2) {
            assert!(pair[0].sell_price >= pair[1].sell_price);
        }
    };

    let mut last = LimitOrderId::default();
    app_fixture.with_app(|app| {
        let results = query(app, 101, None, None);
        assert_eq!(results.len(), 101);
        descending(&results);
        assert_eq!(results.first().unwrap().sell_price, price_of(150));
        assert_eq!(results.last().unwrap().sell_price, price_of(250));

        let results = query(app, 50, None, None);
        assert_eq!(results.len(), 50);
        descending(&results);
        assert_eq!(results.first().unwrap().sell_price, price_of(150));
        assert_eq!(results.last().unwrap().sell_price, price_of(199));
        last = LimitOrderId::from_object_id(results.last().unwrap().base.id).unwrap();
    });

    app_fixture.with_app(|app| {
        let results = query(app, 80, Some(last), None);
        assert_eq!(results.len(), 80);
        assert_eq!(results.first().unwrap().base.id, last.to_object_id());
        descending(&results);
        assert_eq!(results.first().unwrap().sell_price, price_of(199));
        assert_eq!(results.last().unwrap().sell_price, price_of(250));
        last = LimitOrderId::from_object_id(results.last().unwrap().base.id).unwrap();
    });

    // Cancel the order and query from its id and price.
    let order = app_fixture
        .fixture
        .db
        .get::<chain_core::market::LimitOrderObject>(last.to_object_id())
        .unwrap()
        .clone();
    let cancelled_price = order.sell_price;
    app_fixture.fixture.cancel_limit_order(&order).unwrap();
    app_fixture.with_app(|app| {
        let results = query(app, 50, Some(last), Some(cancelled_price));
        assert_eq!(results.len(), 50);
        assert!(results.first().unwrap().base.id > last.to_object_id());
        assert_eq!(results.first().unwrap().sell_price, cancelled_price);
        descending(&results);
        assert_eq!(results.first().unwrap().sell_price, price_of(250));
        assert_eq!(results.last().unwrap().sell_price, price_of(279));
        last = LimitOrderId::from_object_id(results.last().unwrap().base.id).unwrap();
    });

    // Cancel again: the next query starts below the cancelled price.
    let order = app_fixture
        .fixture
        .db
        .get::<chain_core::market::LimitOrderObject>(last.to_object_id())
        .unwrap()
        .clone();
    let cancelled_price = order.sell_price;
    app_fixture.fixture.cancel_limit_order(&order).unwrap();
    app_fixture.with_app(|app| {
        let results = query(app, 101, Some(last), Some(cancelled_price));
        assert_eq!(results.len(), 71);
        assert!(results.first().unwrap().base.id > last.to_object_id());
        assert!(results.first().unwrap().sell_price < cancelled_price);
        descending(&results);
        assert_eq!(results.first().unwrap().sell_price, price_of(280));
        assert_eq!(results.last().unwrap().sell_price, price_of(350));

        // Without a start price the cancelled id is not found.
        assert!(DatabaseApi::new(app)
            .get_account_limit_orders("seller", &core_symbol, "CNY", 101, Some(last), None)
            .is_err());
    });
}

/// `database_api_tests/get_signatures_non_immediate_owner`: potential and
/// required signatures when active and owner authorities reference accounts,
/// before and after the core-584 hardfork.
#[test]
fn get_signatures_non_immediate_owner() {
    use app_core::database_api::DatabaseApi;
    use chain_core::database::Database;
    use chain_core::helpers::TimePointSec;
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::FlatSet;
    use protocol::core::operations::Operation;
    use protocol::core::transaction::SignedTransaction;
    use protocol::ops::transfer::TransferOperation;

    let mut fixture =
        DatabaseFixture::for_test("get_signatures_non_immediate_owner", "database_api_tests");
    let key = |name: &str| keys::generate_private_key(name);
    let (nathan_key1, nathan_key2) = (key("key1"), key("key2"));
    let (ashley_key1, ashley_key2) = (key("akey1"), key("akey2"));
    let (oliver_key1, oliver_key2) = (key("okey1"), key("okey2"));
    let pub_active = keys::public_key_of(&nathan_key1);
    let pub_owner = keys::public_key_of(&nathan_key2);
    let a_active = keys::public_key_of(&ashley_key1);
    let a_owner = keys::public_key_of(&ashley_key2);
    let o_active = keys::public_key_of(&oliver_key1);
    let o_owner = keys::public_key_of(&oliver_key2);
    let nathan = fixture.create_account("nathan", pub_active).unwrap();
    let ashley = fixture.create_account("ashley", a_active).unwrap();
    let oliver = fixture.create_account("oliver", o_active).unwrap();

    let mixed_authority = |key, account| {
        let mut auth = Authority::default();
        auth.weight_threshold = 1;
        auth.key_auths.insert(key, 1);
        auth.account_auths.insert(account, 1);
        auth
    };
    let key_authority = |key| {
        let mut auth = Authority::default();
        auth.weight_threshold = 1;
        auth.key_auths.insert(key, 1);
        auth
    };
    for (account, active, owner, signer) in [
        (nathan, mixed_authority(pub_active, ashley), mixed_authority(pub_owner, oliver), &nathan_key1),
        (ashley, key_authority(a_active), key_authority(a_owner), &ashley_key1),
        (oliver, key_authority(o_active), key_authority(o_owner), &oliver_key1),
    ] {
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::AccountUpdate(AccountUpdateOperation {
            account,
            active: Some(active),
            owner: Some(owner),
            ..AccountUpdateOperation::default()
        })];
        fixture.set_expiration();
        fixture.sign(signer);
        fixture
            .push_transaction_with(Database::SKIP_TRANSACTION_DUPE_CHECK)
            .unwrap();
    }
    fixture.trx_clear();

    // An operation requiring active.
    let active_trx = {
        let mut trx = fixture.trx.clone();
        trx.operations = vec![Operation::Transfer(TransferOperation {
            from: nathan,
            to: protocol::types::ids::AccountId::default(),
            ..TransferOperation::default()
        })];
        SignedTransaction::new(trx, Vec::new())
    };
    // An operation requiring owner.
    let owner_trx = {
        let mut trx = fixture.trx.clone();
        trx.operations = vec![Operation::AccountUpdate(AccountUpdateOperation {
            account: nathan,
            owner: Some(key_authority(pub_owner)),
            ..AccountUpdateOperation::default()
        })];
        SignedTransaction::new(trx, Vec::new())
    };
    let keys_of = |items: &[&protocol::auth::compat::PublicKey]| -> FlatSet<protocol::auth::compat::PublicKey> {
        items.iter().map(|key| (*key).clone()).collect()
    };

    let mut app_fixture = AppFixture::with_fixture(fixture);
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let mut pub_keys = api.get_potential_signatures(&active_trx).unwrap();
        assert!(pub_keys.contains(&pub_active));
        assert!(pub_keys.contains(&pub_owner));
        assert!(pub_keys.contains(&a_active));
        assert!(!pub_keys.contains(&a_owner));
        assert!(pub_keys.contains(&o_active));
        assert!(!pub_keys.contains(&o_owner));
        pub_keys = api.get_required_signatures(&active_trx, &keys_of(&[&a_owner, &o_owner])).unwrap();
        assert!(pub_keys.is_empty());

        pub_keys = api.get_potential_signatures(&owner_trx).unwrap();
        assert!(!pub_keys.contains(&pub_active));
        assert!(!pub_keys.contains(&a_active));
        assert!(!pub_keys.contains(&a_owner));
        assert!(pub_keys.contains(&pub_owner));
        assert!(pub_keys.contains(&o_active));
        assert!(!pub_keys.contains(&o_owner));
        pub_keys = api.get_required_signatures(&owner_trx, &keys_of(&[&a_owner, &o_owner])).unwrap();
        assert!(pub_keys.is_empty());
    });

    // Past the core-584 hardfork the owner authority of nested accounts counts.
    app_fixture
        .fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_584_time(), true, SKIP_ALL)
        .unwrap();
    let _ = TimePointSec::default();
    app_fixture.with_app(|app| {
        let api = DatabaseApi::new(app);
        let mut pub_keys = api.get_potential_signatures(&active_trx).unwrap();
        for key in [&pub_active, &a_active, &a_owner, &pub_owner, &o_active, &o_owner] {
            assert!(pub_keys.contains(key));
        }
        pub_keys = api.get_required_signatures(&active_trx, &keys_of(&[&a_owner])).unwrap();
        assert!(pub_keys.contains(&a_owner));
        pub_keys = api.get_required_signatures(&active_trx, &keys_of(&[&o_owner])).unwrap();
        assert!(pub_keys.contains(&o_owner));

        pub_keys = api.get_potential_signatures(&owner_trx).unwrap();
        assert!(!pub_keys.contains(&pub_active));
        assert!(!pub_keys.contains(&a_active));
        assert!(!pub_keys.contains(&a_owner));
        assert!(pub_keys.contains(&pub_owner));
        assert!(pub_keys.contains(&o_active));
        assert!(pub_keys.contains(&o_owner));
        pub_keys = api.get_required_signatures(&owner_trx, &keys_of(&[&a_owner, &o_owner])).unwrap();
        assert!(!pub_keys.contains(&a_owner));
        assert!(pub_keys.contains(&o_owner));
    });
}

/// `database_api_tests/get_trade_history`: the market history plugin records a
/// fill, and the API serves it for both market directions and by sequence.
///
/// The C++ also checks `get_next_object_id` here; that method reads the
/// api_helper_indexes plugin's snapshot, which app-core can not reach, so only
/// the trade history is ported.
#[test]
fn get_trade_history() {
    use app_core::database_api::DatabaseApi;
    use parity_vectors::database_fixture::DatabaseFixture;
    use parity_vectors::keys;
    use protocol::asset::asset::{Asset, Price};
    use protocol::types::ids::AssetId;

    use app_core::config_util::OptionsMap;
    use app_core::plugin::AbstractPlugin;
    use plugin_market_history::plugin::MarketHistoryPlugin;

    use crate::helpers::create_sell_order;

    let fixture = DatabaseFixture::for_test("get_trade_history", "database_api_tests");
    let mut app_fixture = AppFixture::with_fixture(fixture);

    // Start the market history plugin on the fixture's application, as the
    // C++ fixture's app has it enabled.
    app_fixture
        .app
        .add_available_plugin(Box::new(MarketHistoryPlugin::new(&app_fixture.app)));
    app_fixture.app.enable_plugin("market_history").unwrap();
    app_fixture
        .app
        .with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");
    app_fixture
        .app
        .with_plugin_as::<MarketHistoryPlugin, _>("market_history", |plugin| {
            plugin.plugin_initialize(&OptionsMap::new()).unwrap();
            plugin.plugin_startup().unwrap();
        })
        .unwrap();
    app_fixture
        .app
        .with_chain_database_mut(|db| std::mem::swap(db, &mut app_fixture.fixture.db))
        .expect("the application owns a database handle");

    let key = |name: &str| keys::generate_private_key(name);
    let bob = app_fixture.fixture.create_account("bob", keys::public_key_of(&key("bob"))).unwrap();
    let alice = app_fixture.fixture.create_account("alice", keys::public_key_of(&key("alice"))).unwrap();
    let eur = app_fixture.fixture.create_user_issued_asset("EUR").unwrap();
    let usd = app_fixture.fixture.create_user_issued_asset("USD").unwrap();
    app_fixture.fixture.issue_uia(bob, Asset::new(1_000_000, usd)).unwrap();
    app_fixture.fixture.issue_uia(alice, Asset::new(1_000_000, eur)).unwrap();

    // Two crossing orders: the second fills the first.
    let core = AssetId::default();
    create_sell_order(&mut app_fixture.fixture, bob, Asset::new(200, usd), Asset::new(210, eur), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core));
    create_sell_order(&mut app_fixture.fixture, alice, Asset::new(210, eur), Asset::new(200, usd), parity_vectors::database_fixture::maximum_time(), Price::unit_price(core));

    // Generate the block and feed it to the plugin.
    let block = app_fixture.fixture.generate_block();
    app_fixture.fixture.db.restore_applied_operations();
    {
        let AppFixture { fixture, app } = &mut app_fixture;
        app.with_plugin_as::<MarketHistoryPlugin, _>("market_history", |plugin| {
            plugin.update_market_histories(&mut fixture.db, &block).unwrap();
        })
        .unwrap();
    }

    app_fixture.with_app(|app| {
        let mut options = app.get_options();
        options.has_market_history_plugin = true;
        let api = DatabaseApi::with_options(app, options);
        let now = app.with_chain_database(|db| db.head_block_time()).unwrap();
        let day_ago = protocol::core::base::TimePointSec::new(now.sec_since_epoch() - 86_400);

        let history = api.get_trade_history("EUR", "USD", now, day_ago, 100).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].price, "1.05");
        assert_eq!(history[0].amount, "2");
        assert_eq!(history[0].value, "2.10");
        assert_eq!(history[0].type_, "sell");
        assert_eq!(history[0].side1_account_id.instance, bob.instance);
        assert_eq!(history[0].side2_account_id.instance, alice.instance);

        let history = api.get_trade_history("USD", "EUR", now, day_ago, 100).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].price, "0.9523809523809523809");
        assert_eq!(history[0].amount, "2.10");
        assert_eq!(history[0].value, "2");
        assert_eq!(history[0].type_, "buy");
        assert_eq!(history[0].side1_account_id.instance, bob.instance);
        assert_eq!(history[0].side2_account_id.instance, alice.instance);

        let history = api.get_trade_history_by_sequence("EUR", "USD", 2, day_ago, 100).unwrap();
        assert_eq!(history[0].price, "1.05");
        assert_eq!(history[0].amount, "2");
        assert_eq!(history[0].value, "2.10");
        assert_eq!(history[0].type_, "sell");
        assert_eq!(history[0].side1_account_id.instance, bob.instance);
        assert_eq!(history[0].side2_account_id.instance, alice.instance);

        let history = api.get_trade_history_by_sequence("USD", "EUR", 2, day_ago, 100).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].price, "0.9523809523809523809");
        assert_eq!(history[0].amount, "2.10");
        assert_eq!(history[0].value, "2");
        assert_eq!(history[0].type_, "buy");
        assert_eq!(history[0].side1_account_id.instance, bob.instance);
        assert_eq!(history[0].side2_account_id.instance, alice.instance);
    });
}

/// `database_api_tests/subscription_notification_test`: per-API object
/// subscriptions, auto-subscription toggles, `notify_remove_create`, and
/// `cancel_all_subscriptions` across 60 database API instances.
#[test]
fn subscription_notification_test() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use app_core::application::ApplicationOptions;
    use app_core::database_api::DatabaseApi;
    use parity_vectors::actors;
    use parity_vectors::database_fixture::{maximum_time, SKIP_ALL};
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::types::ids::{AccountId, AssetId, HtlcId};

    use crate::helpers::{AppFixture, create_uia};
    use crate::htlc_tests::{create_htlc, set_htlc_committee_parameters, sha256_hash};

    fn full_transfer(fixture: &mut parity_vectors::database_fixture::DatabaseFixture, from: AccountId, to: AccountId, amount: Asset) {
        let op = protocol::ops::transfer::TransferOperation {
            from, to,
            amount,
            ..Default::default()
        };
        fixture.trx_clear();
        fixture.trx.operations = vec![Operation::Transfer(op)];
        fixture.set_expiration();
        fixture.set_fees();
        fixture.push_transaction_with(parity_vectors::database_fixture::SKIP_ALL & !chain_core::database::Database::SKIP_TRANSACTION_DUPE_CHECK).unwrap();
        fixture.trx_clear();
    }

    let mut app_fixture = AppFixture::for_test("subscription_notification_test", "database_api_tests");
    let fixture = &mut app_fixture.fixture;
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1468_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    set_htlc_committee_parameters(fixture);
    fixture.generate_block();
    fixture.set_expiration();
    actors!(*fixture, alice, bob);
    let core = AssetId::default();
    full_transfer(fixture, AccountId::default(), alice.id, Asset::new(100 * 100_000, core));
    let uia = create_uia(fixture, "UIATEST", AccountId::default(), 1).unwrap();
    // Alice creates an HTLC paying 3 CORE to Bob, as in the C++ test.
    let pre_image: Vec<u8> = (0..256u32).map(|i| (i * 37 + 11) as u8).collect();
    let htlc_op = create_htlc(
        fixture, alice.id, bob.id,
        Asset::new(3 * 100_000, core),
        sha256_hash(&pre_image), 256, 60, None,
    );
    fixture.trx_clear();
    fixture.trx.operations = vec![Operation::HtlcCreate(htlc_op)];
    fixture.set_expiration();
    fixture.sign(&alice.private_key);
    fixture.push_transaction_with(0).unwrap();
    fixture.trx_clear();
    crate::history_api_tests::start_account_history(&mut app_fixture);

    let counts: Vec<Rc<RefCell<u32>>> = (0..60).map(|_| Rc::new(RefCell::new(0u32))).collect();
    let expected: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(vec![0; 60]));
    let apis: Vec<DatabaseApi> = app_fixture.with_app(|app| {
        let mut opt = ApplicationOptions::get_default();
        opt.enable_subscribe_to_all = true;
        (0..60)
            .map(|i| {
                let counter = Rc::clone(&counts[i]);
                let cb = Rc::new(move |_: &fc_base::variant::Variant| {
                    *counter.borrow_mut() += 1;
                });
                let api = if i == 1 {
                    DatabaseApi::with_options(app, opt.clone())
                } else {
                    DatabaseApi::new(app)
                };
                api.set_subscribe_callback(Some(cb), i == 1).unwrap();
                if i >= 30 {
                    api.set_auto_subscription(false);
                }
                api
            })
            .collect()
    });
    let api = |n: usize| &apis[n - 1];
    let check = |expected: &Rc<RefCell<Vec<u32>>>, counts: &[Rc<RefCell<u32>>], phase: &str| {
        for i in 0..60 {
            let want = expected.borrow()[i];
            let got = *counts[i].borrow();
            if want > 0 {
                assert!(want <= got, "{} api{}: expected at least {want}, got {got}", phase, i + 1);
            } else {
                assert_eq!(got, 0, "{} api{}: expected no notifications", phase, i + 1);
            }
            expected.borrow_mut()[i] = 0;
            *counts[i].borrow_mut() = 0;
        }
    };
    let inc = |expected: &Rc<RefCell<Vec<u32>>>, ids: &[usize]| {
        for id in ids {
            expected.borrow_mut()[*id - 1] += 1;
        }
    };
    let generate_block = |app_fixture: &mut AppFixture| {
        let block = app_fixture.fixture.generate_block();
        crate::history_api_tests::apply_block_to_history(
            &mut app_fixture.fixture, &app_fixture.app, &block,
        );
        app_fixture.fixture.db.notify_changed_objects();
        app_fixture.with_app(|app| app.dispatch_notifications());
    };
    let account_ids = [alice.id.to_object_id()];
    let account_names = ["alice".to_string()];
    let asset_names = ["UIATEST".to_string()];
    let htlc_id = HtlcId::new(0).unwrap();

    app_fixture.with_app(|_| {
        assert!(api(1).set_subscribe_callback(None, true).is_err());
        api(1).set_subscribe_callback(None, false).unwrap();
        let cb = Rc::clone(&counts[0]);
        api(1).set_subscribe_callback(Some(Rc::new(move |_: &fc_base::variant::Variant| {
            *cb.borrow_mut() += 1;
        })), false).unwrap();

        // `get_objects`, `get_accounts`, `lookup_accounts`, `get_assets`, `get_htlc`.
        for (n, subscribe) in [(1, None), (11, Some(true)), (21, Some(false)), (31, None), (41, Some(true)), (51, Some(false))] {
            api(n).get_objects(&account_ids, subscribe).unwrap();
        }
        for (n, subscribe) in [(4, None), (14, Some(true)), (24, Some(false)), (34, None), (44, Some(true)), (54, Some(false))] {
            api(n).get_accounts(&account_names, subscribe).unwrap();
        }
        for (n, subscribe) in [(5, None), (15, Some(true)), (25, Some(false)), (35, None), (45, Some(true)), (55, Some(false))] {
            api(n).lookup_accounts("ali", 1, subscribe).unwrap();
        }
        for (n, subscribe) in [(6, None), (16, Some(true)), (26, Some(false)), (36, None), (46, Some(true)), (56, Some(false))] {
            api(n).lookup_accounts("alice", 3, subscribe).unwrap();
        }
        for (n, subscribe) in [(7, None), (17, Some(true)), (27, Some(false)), (37, None), (47, Some(true)), (57, Some(false))] {
            api(n).get_assets(&asset_names, subscribe).unwrap();
        }
        for (n, subscribe) in [(8, None), (18, Some(true)), (28, Some(false)), (38, None), (48, Some(true)), (58, Some(false))] {
            api(n).get_htlc(htlc_id, subscribe).unwrap();
        }
    });
    generate_block(&mut app_fixture);
    inc(&expected, &[1, 11, 41, 2, 4, 14, 44, 5, 15, 45, 7, 17, 47, 8, 18, 48]);
    check(&expected, &counts, "phase1");

    full_transfer(&mut app_fixture.fixture, AccountId::default(), alice.id, Asset::new(1, core));
    generate_block(&mut app_fixture);
    inc(&expected, &[2]);
    check(&expected, &counts, "phase2");

    let obj_ids = [app_fixture.fixture.db.get_dynamic_global_properties().base.id];
    app_fixture.with_app(|_| {
        api(3).get_objects(&obj_ids, None).unwrap();
        api(4).get_full_accounts(&account_names, Some(true)).unwrap();
        api(14).get_full_accounts(&account_names, Some(false)).unwrap();
        api(24).get_full_accounts(&account_names, None).unwrap();
        api(34).get_full_accounts(&account_names, Some(true)).unwrap();
        api(44).get_full_accounts(&account_names, Some(false)).unwrap();
        api(54).get_full_accounts(&account_names, None).unwrap();
        api(5).get_full_accounts(&account_names, Some(false)).unwrap();
    });
    full_transfer(&mut app_fixture.fixture, AccountId::default(), alice.id, Asset::new(1, core));
    generate_block(&mut app_fixture);
    inc(&expected, &[2, 3, 4, 24, 34]);
    check(&expected, &counts, "phase3");

    app_fixture.with_app(|_| {
        api(6).set_auto_subscription(false);
        api(6).get_objects(&obj_ids, None).unwrap();
    });
    generate_block(&mut app_fixture);
    inc(&expected, &[3]);
    check(&expected, &counts, "phase4");

    let bob_names = ["bob".to_string()];
    app_fixture.with_app(|_| {
        api(5).set_auto_subscription(false);
        api(5).get_full_accounts(&bob_names, Some(true)).unwrap();
        api(6).get_full_accounts(&bob_names, Some(false)).unwrap();
    });
    full_transfer(&mut app_fixture.fixture, AccountId::default(), bob.id, Asset::new(1, core));
    generate_block(&mut app_fixture);
    inc(&expected, &[2, 3, 5]);
    check(&expected, &counts, "phase5");

    app_fixture.with_app(|_| {
        api(6).set_auto_subscription(true);
        api(6).get_objects(&obj_ids, None).unwrap();
    });
    generate_block(&mut app_fixture);
    inc(&expected, &[3, 6]);
    check(&expected, &counts, "phase6");

    let cb5 = Rc::clone(&counts[4]);
    app_fixture.with_app(|_| {
        api(5).set_subscribe_callback(Some(Rc::new(move |_: &fc_base::variant::Variant| {
            *cb5.borrow_mut() += 1;
        })), false).unwrap();
        api(6).cancel_all_subscriptions();
        api(6).get_objects(&obj_ids, None).unwrap();
    });
    full_transfer(&mut app_fixture.fixture, alice.id, bob.id, Asset::new(1, core));
    generate_block(&mut app_fixture);
    inc(&expected, &[2, 3, 4, 24, 34]);
    check(&expected, &counts, "phase7");
    let _ = (uia, maximum_time());
}
