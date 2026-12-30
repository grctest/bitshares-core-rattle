//! Port of `tests/cli/main.cpp`.
//!
//! The C++ `cli_fixture` starts a witness node and connects a wallet to it
//! over websocket RPC. The port's fixture is
//! [`wallet_api::fixture::FixtureNode`], an in-memory chain that answers the
//! wallet's queries but does not execute transactions. The genesis accounts
//! the CLI suite relies on (`committee-account` 1.2.0, `nathan` 1.2.17, the
//! core asset BTS 1.3.0) are seeded into it.
//!
//! | C++ case | Here |
//! |---|---|
//! | `cli_connect`, `cli_quit`, `cli_help_gethelp` | ported |
//! | `cli_sign_tx_with_unnecessary_signature`, `cli_sign_tx_builder_with_unnecessary_signature`, `cli_get_available_transaction_signers`, `cli_cant_get_signers_from_modified_transaction`, `cli_sign_message`, `cli_get_signed_transaction_signers`, `saving_keys_wallet_test` | ported |
//! | `upgrade_nathan_account`, `create_new_account`, `uia_tests`, `mpa_tests`, `cli_vote_for_2_witnesses`, `cli_set_voting_proxy`, `cli_confidential_tx_test`, `account_history_pagination`, `cli_multisig_transaction`, `cli_create_htlc`, `general_storage`, `cli_use_authorized_transfer`, `cli_create_htlc_bsip64`, `cli_broadcast_transaction_synchronous` | ported against the in-memory fixture, which applies the transactions, advances the head and stores operation history |
//!
//! The one `gethelp` assertion of `cli_help_gethelp` is split out as
//! `cli_gethelp_usage_examples`; `wallet-api::gethelp` now appends the C++
//! `usage:` examples, so it is ported too.

use std::collections::BTreeSet;

use fc_base::variant::Variant;
use protocol::asset::asset::Asset;
use protocol::core::base::SignatureType;
use protocol::core::operations::Operation;
use protocol::core::transaction::SignedTransaction;
use protocol::ops::transfer::TransferOperation;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::public_key::PublicKeyType;
use wallet_api::error::WalletError;
use wallet_api::fixture::FixtureNode;
use wallet_api::keys::{
    derive_private_key, normalize_brain_key, private_key_from_wif, private_key_to_wif,
    public_key_from_secret, sha512, PlainKeys,
};
use wallet_api::results::format_result;
use wallet_api::wallet::{encapsulate_message, hex_to_bytes, WalletApi};
use wallet_api::wallet_data::{load_wallet_data, WalletData};

/// The nathan key of the C++ fixture:
/// `5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3`.
const NATHAN_WIF: &str = "5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3";

/// A wallet file path per test (the C++ `app_dir` per fixture).
fn wallet_path(name: &str) -> String {
    std::env::temp_dir()
        .join(format!("cli-tests-{name}-{}.json", std::process::id()))
        .to_string_lossy()
        .to_string()
}

/// The public key of [`NATHAN_WIF`].
fn nathan_public_key() -> PublicKeyType {
    let secret = private_key_from_wif(NATHAN_WIF).unwrap();
    public_key_from_secret(&secret)
}

/// The C++ `cli_fixture` constructor: a chain with the genesis accounts, a
/// wallet file, the password set and nathan's key imported.
///
/// `configure` adds the accounts a case registers before it starts, since the
/// in-memory chain does not execute the registration.
fn cli_fixture_with(
    name: &str,
    configure: impl FnOnce(FixtureNode) -> FixtureNode,
) -> (FixtureNode, WalletApi<FixtureNode>, PublicKeyType) {
    let nathan_pub = nathan_public_key();
    let committee_pub = public_key_from_secret(&derive_private_key("COMMITTEE BRAIN", 0).unwrap());
    let init0_pub = public_key_from_secret(&derive_private_key("INIT0 BRAIN", 0).unwrap());
    let mut node = FixtureNode::new()
        .with_account("1.2.0", "committee-account", &[committee_pub])
        .with_account("1.2.17", "nathan", &[nathan_pub])
        .with_account("1.2.16", "init0", &[init0_pub])
        .with_asset("1.3.0", "BTS", 5, "1.2.0");
    {
        use fc_base::variant::Variant;
        use fc_base::variant_object::MutableVariantObject;
        use wallet_api::objects::{AccountObject, JsonObject};
        let mut nathan = node.accounts.get("1.2.17").unwrap().clone();
        let mut obj = MutableVariantObject::from(nathan.as_object().clone());
        obj.set("membership_expiration_date", Variant::string("2020-01-01T00:00:00"));
        nathan = AccountObject::from_variant(&obj.as_variant()).unwrap();
        node.accounts.insert("1.2.17".to_string(), nathan);
    }
    let mut node = configure(node);
    node.fees = node.fees.clone().with_fee(
        35, // custom_operation
        protocol::asset::asset::Asset::new(100, AssetId::default()),
    );

    let mut wallet = WalletApi::new(WalletData::default(), node.clone()).unwrap();
    wallet.set_wallet_filename(&wallet_path(name));
    wallet.set_password("supersecret").unwrap();
    wallet.unlock("supersecret").unwrap();

    assert_eq!(NATHAN_WIF, "5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3");
    assert!(wallet.import_key("nathan", NATHAN_WIF).unwrap());
    (node, wallet, nathan_pub)
}

fn cli_fixture(name: &str) -> (FixtureNode, WalletApi<FixtureNode>, PublicKeyType) {
    cli_fixture_with(name, |node| node)
}

/// A deterministic key pair for a named account.
fn key_pair(seed: &str) -> (String, PublicKeyType) {
    let secret = derive_private_key(seed, 0).unwrap();
    (private_key_to_wif(&secret), public_key_from_secret(&secret))
}

// -- ported cases ---------------------------------------------------------

/// `cli/cli_connect`: start the server and connect with the CLI's calls.
///
/// The C++ case only prints a message; the fixture constructor does the work.
#[test]
fn cli_connect() {
    let (_node, wallet, nathan_pub) = cli_fixture("connect");
    assert!(!wallet.is_locked());
    assert!(wallet.keys.contains_key(&nathan_pub));
    assert_eq!(wallet.chain_id, wallet_api::fixture::FIXTURE_CHAIN_ID);
}

/// `cli/cli_quit`: `quit` cancels the CLI.
#[test]
fn cli_quit() {
    let (_node, wallet, _) = cli_fixture("quit");
    // BOOST_CHECK_THROW( con.wallet_api_ptr->quit(), fc::canceled_exception );
    assert!(matches!(wallet.quit(), Err(WalletError::Canceled)));
}

/// `cli/cli_help_gethelp`, the `help` half.
#[test]
fn cli_help() {
    let (_node, wallet, _) = cli_fixture("help");
    // auto formatters = con.wallet_api_ptr->get_result_formatters();
    // string result = con.wallet_api_ptr->help();
    let result = wallet.help();
    // BOOST_CHECK( result.find("gethelp") != string::npos );
    assert!(result.contains("gethelp"));
    // if( formatters.find("help") != formatters.end() ) {
    //    string output = formatters["help"](fc::variant(result), fc::variants());
    //    BOOST_CHECK( output.find("gethelp") != string::npos );
    let output = format_result("help", &Variant::string(result.clone()), &wallet)
        .unwrap()
        .unwrap();
    assert!(output.contains("gethelp"));
}

/// `cli/cli_help_gethelp`, the `gethelp` half.
#[test]
fn cli_gethelp_usage_examples() {
    let (_node, wallet, _) = cli_fixture("gethelp");
    // string result = con.wallet_api_ptr->gethelp( "transfer" );
    // BOOST_CHECK( result.find("usage") != string::npos );
    let result = wallet.gethelp("transfer").unwrap();
    assert!(result.contains("usage"));
    // if( formatters.find("gethelp") != formatters.end() ) {
    //    string output = formatters["gethelp"](fc::variant(result), fc::variants());
    //    BOOST_CHECK( output.find("usage") != string::npos );
    let output = format_result("gethelp", &Variant::string(result), &wallet)
        .unwrap()
        .unwrap();
    assert!(output.contains("usage"));
}

/// `cli/cli_sign_tx_with_unnecessary_signature`: an explicit extra key adds a
/// second signature.
#[test]
fn cli_sign_tx_with_unnecessary_signature() {
    let (bob_wif, bob_pub) = key_pair("BOB BRAIN");
    let (_node, mut wallet, nathan_pub) = cli_fixture_with("sign-extra", |node| {
        let (_, charlie_pub) = key_pair("CHARLIE BRAIN");
        node.with_account("1.2.18", "bob", &[bob_pub])
            .with_account("1.2.19", "charlie", &[charlie_pub])
    });

    let nathan_acct = wallet.get_account("nathan").unwrap();
    // The C++ INVOKEs upgrade_nathan_account here; the in-memory chain does
    // not apply the upgrade, and signing does not need it.

    // BOOST_CHECK(con.wallet_api_ptr->import_key("bob", bob_bki.wif_priv_key));
    assert!(wallet.import_key("bob", &bob_wif).unwrap());

    let charlie = wallet.get_account("charlie").unwrap();
    let from = AccountId::parse(&nathan_acct.id().unwrap()).unwrap();
    let to = AccountId::parse(&charlie.id().unwrap()).unwrap();
    let mut top = TransferOperation {
        from,
        to,
        amount: Asset::new(5000, AssetId::new(0).unwrap()),
        ..TransferOperation::default()
    };
    // top.fee = db->current_fee_schedule().calculate_fee(top);
    top.fee = wallet
        .current_fees()
        .unwrap()
        .fee(&Operation::Transfer(top.clone()));

    let mut test_tx = SignedTransaction::default();
    test_tx.transaction.operations.push(Operation::Transfer(top));

    // Sign with nathan's implied key and bob's explicit, unnecessary key.
    let signed_trx = wallet
        .sign_transaction2(test_tx, &[bob_pub], false)
        .unwrap();

    // BOOST_CHECK_EQUAL(signed_trx.signatures.size(), 2);
    assert_eq!(signed_trx.signatures.len(), 2);
    let signers = wallet.get_transaction_signers(&signed_trx).unwrap();

    // BOOST_CHECK_EQUAL(nathan_acct.active.get_keys().size(), 1);
    let nathan_active = nathan_acct.active_keys().unwrap();
    assert_eq!(nathan_active.len(), 1);
    let expected_signers: BTreeSet<PublicKeyType> =
        [bob_pub, nathan_active[0]].into_iter().collect();
    // BOOST_CHECK(signers == expected_signers);
    assert_eq!(signers, expected_signers);
    assert_eq!(nathan_active[0], nathan_pub);
}

/// `cli/cli_sign_tx_builder_with_unnecessary_signature`: the same, through a
/// builder transaction.
#[test]
fn cli_sign_tx_builder_with_unnecessary_signature() {
    let (bob_wif, bob_pub) = key_pair("BOB BRAIN");
    let (_node, mut wallet, _) = cli_fixture_with("sign-extra-builder", |node| {
        let (_, charlie_pub) = key_pair("CHARLIE BRAIN");
        node.with_account("1.2.18", "bob", &[bob_pub])
            .with_account("1.2.19", "charlie", &[charlie_pub])
    });

    let nathan_acct = wallet.get_account("nathan").unwrap();
    assert!(wallet.import_key("bob", &bob_wif).unwrap());

    let charlie = wallet.get_account("charlie").unwrap();
    let tx_handle = wallet.begin_builder_transaction();
    let top = TransferOperation {
        from: AccountId::parse(&nathan_acct.id().unwrap()).unwrap(),
        to: AccountId::parse(&charlie.id().unwrap()).unwrap(),
        amount: Asset::new(5000, AssetId::new(0).unwrap()),
        ..TransferOperation::default()
    };
    wallet
        .add_operation_to_builder_transaction(tx_handle, Operation::Transfer(top))
        .unwrap();
    wallet
        .set_fees_on_builder_transaction(tx_handle, "1.3.0")
        .unwrap();

    let signed_trx = wallet
        .sign_builder_transaction2(tx_handle, &[bob_pub], false)
        .unwrap();

    assert_eq!(signed_trx.signatures.len(), 2);
    let signers = wallet.get_transaction_signers(&signed_trx).unwrap();
    let nathan_active = nathan_acct.active_keys().unwrap();
    assert_eq!(nathan_active.len(), 1);
    let expected_signers: BTreeSet<PublicKeyType> =
        [bob_pub, nathan_active[0]].into_iter().collect();
    assert_eq!(signers, expected_signers);
}

/// `cli/cli_get_available_transaction_signers`: every signer is recovered,
/// and only the known account has a key reference.
#[test]
fn cli_get_available_transaction_signers() {
    let (test_wif, test_pub) = key_pair("TEST BRAIN");
    let (_node, wallet, _) = cli_fixture_with("available-signers", |node| {
        node.with_account("1.2.30", "test", &[test_pub])
    });
    let test_acc = wallet.get_account("test").unwrap();
    let test_id = test_acc.id().unwrap();

    let mut trx = SignedTransaction::default();
    trx.transaction
        .operations
        .push(Operation::Transfer(TransferOperation::default()));

    // Sign with the test key, then with two keys the chain does not know.
    let chain_id = wallet.chain_id_type().unwrap();
    let test_secret = private_key_from_wif(&test_wif).unwrap();
    let digest = trx.sig_digest(&chain_id).unwrap();
    let signature = test_secret.sign_canonical(digest.as_bytes());
    trx.signatures.push(SignatureType(signature.to_bytes()));

    let extra_1 = derive_private_key("EXTRA KEY ONE", 0).unwrap();
    let digest = trx.sig_digest(&chain_id).unwrap();
    let signature = extra_1.sign_canonical(digest.as_bytes());
    trx.signatures.push(SignatureType(signature.to_bytes()));
    let extra_1_pub = public_key_from_secret(&extra_1);

    let extra_2 = derive_private_key("EXTRA KEY TWO", 0).unwrap();
    let digest = trx.sig_digest(&chain_id).unwrap();
    let signature = extra_2.sign_canonical(digest.as_bytes());
    trx.signatures.push(SignatureType(signature.to_bytes()));
    let extra_2_pub = public_key_from_secret(&extra_2);

    // flat_set<public_key_type> expected_signers = {test_bki.pub_key,
    //    privkey_1.get_public_key(), privkey_2.get_public_key()};
    let expected_signers: BTreeSet<PublicKeyType> =
        [test_pub, extra_1_pub, extra_2_pub].into_iter().collect();
    let signers = wallet.get_transaction_signers(&trx).unwrap();
    assert_eq!(signers, expected_signers);

    // Only the test account is referenced by its key.
    let keys: Vec<PublicKeyType> = expected_signers.iter().cloned().collect();
    let mut key_refs = wallet.get_key_references(&keys).unwrap();
    key_refs.sort();
    let mut expected_key_refs = vec![Vec::<String>::new(), Vec::new(), vec![test_id]];
    expected_key_refs.sort();
    assert_eq!(key_refs, expected_key_refs);
}

/// `cli/cli_cant_get_signers_from_modified_transaction`: after the operations
/// are cleared, the recovered signers no longer match the signer.
#[test]
fn cli_cant_get_signers_from_modified_transaction() {
    let (test_wif, _test_pub) = key_pair("TEST BRAIN");
    let (_node, wallet, _) = cli_fixture_with("modified-signers", |node| {
        node.with_account("1.2.30", "test", &[public_key_from_secret(
            &derive_private_key("TEST BRAIN", 0).unwrap(),
        )])
    });

    let mut trx = SignedTransaction::default();
    trx.transaction
        .operations
        .push(Operation::Transfer(TransferOperation::default()));
    let chain_id = wallet.chain_id_type().unwrap();
    let test_secret = private_key_from_wif(&test_wif).unwrap();
    let digest = trx.sig_digest(&chain_id).unwrap();
    let signature = test_secret.sign_canonical(digest.as_bytes());
    trx.signatures.push(SignatureType(signature.to_bytes()));

    // modify transaction (MITM attack)
    trx.transaction.operations.clear();

    let expected_signers_of_valid_transaction: BTreeSet<PublicKeyType> =
        [public_key_from_secret(&test_secret)].into_iter().collect();
    let signers = wallet.get_transaction_signers(&trx).unwrap();
    assert_ne!(signers, expected_signers_of_valid_transaction);
}

/// `cli/cli_sign_message`: sign a message with a memo key, then every
/// tampering of message, account, key, block, time or signature fails.
#[test]
fn cli_sign_message() {
    let (_node, mut wallet, nathan_pub) = cli_fixture("sign-message");

    // account does not exist
    // BOOST_REQUIRE_THROW( sign_message( "dan", "123" ), fc::assert_exception );
    assert!(matches!(
        wallet.sign_message("dan", "123"),
        Err(WalletError::AccountNotFound(_))
    ));

    // success
    let mut msg = wallet.sign_message("nathan", "123").unwrap();
    assert_eq!("123", msg.message);
    assert_eq!("nathan", msg.meta.account);
    assert_eq!(nathan_pub.to_base58(), msg.meta.memo_key);
    assert!(msg.signature.is_some());

    let signature_bytes = |msg: &wallet_api::wallet_data::SignedMessage| -> [u8; 65] {
        hex_to_bytes(msg.signature.as_ref().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    };

    // change message, verify failure
    msg.message = "124".to_string();
    assert!(!wallet
        .verify_message(
            &msg.message,
            &msg.meta.account,
            msg.meta.block as i32,
            &msg.meta.time,
            &signature_bytes(&msg)
        )
        .unwrap());
    assert!(!wallet.verify_signed_message(&msg).unwrap());
    assert!(!wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .unwrap());
    msg.message = "123".to_string();

    // change account, verify failure
    // nonexistent account:
    msg.meta.account = "dan".to_string();
    assert!(wallet
        .verify_message(
            &msg.message,
            &msg.meta.account,
            msg.meta.block as i32,
            &msg.meta.time,
            &signature_bytes(&msg)
        )
        .is_err());
    assert!(wallet.verify_signed_message(&msg).is_err());
    assert!(wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .is_err());
    // existing, but wrong account:
    msg.meta.account = "committee-account".to_string();
    assert!(!wallet
        .verify_message(
            &msg.message,
            &msg.meta.account,
            msg.meta.block as i32,
            &msg.meta.time,
            &signature_bytes(&msg)
        )
        .unwrap());
    assert!(!wallet.verify_signed_message(&msg).unwrap());
    assert!(!wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .unwrap());
    msg.meta.account = "nathan".to_string();

    // change key, verify failure
    // The C++ increments a byte of the key data; here the meta key is text.
    let saved_key = msg.meta.memo_key.clone();
    let mut key_chars: Vec<char> = saved_key.chars().collect();
    let last = key_chars.len() - 1;
    key_chars[last] = if key_chars[last] == 'a' { 'b' } else { 'a' };
    msg.meta.memo_key = key_chars.into_iter().collect();
    // The C++ comments out verify_message here: it reads the chain's memo
    // key, not the message's.
    assert!(!wallet.verify_signed_message(&msg).unwrap());
    assert!(!wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .unwrap());
    msg.meta.memo_key = saved_key;

    // change block, verify failure
    msg.meta.block += 1;
    assert!(!wallet
        .verify_message(
            &msg.message,
            &msg.meta.account,
            msg.meta.block as i32,
            &msg.meta.time,
            &signature_bytes(&msg)
        )
        .unwrap());
    assert!(!wallet.verify_signed_message(&msg).unwrap());
    assert!(!wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .unwrap());
    msg.meta.block -= 1;

    // change time, verify failure
    let saved_time = msg.meta.time.clone();
    let mut time_chars: Vec<char> = saved_time.chars().collect();
    time_chars[0] = if time_chars[0] == '9' {
        '0'
    } else {
        (time_chars[0] as u8 + 1) as char
    };
    msg.meta.time = time_chars.into_iter().collect();
    assert!(!wallet
        .verify_message(
            &msg.message,
            &msg.meta.account,
            msg.meta.block as i32,
            &msg.meta.time,
            &signature_bytes(&msg)
        )
        .unwrap());
    assert!(!wallet.verify_signed_message(&msg).unwrap());
    assert!(!wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .unwrap());
    msg.meta.time = saved_time;

    // change signature, verify failure
    let saved_signature = msg.signature.clone().unwrap();
    let mut signature_chars: Vec<char> = saved_signature.chars().collect();
    signature_chars[2] = if signature_chars[2] == '0' { '1' } else { '0' };
    msg.signature = Some(signature_chars.into_iter().collect());
    // Failure to reconstruct the key from the signature is ok as well, so
    // an Err counts like a false result (the C++ catches the exception).
    match wallet.verify_message(
        &msg.message,
        &msg.meta.account,
        msg.meta.block as i32,
        &msg.meta.time,
        &signature_bytes(&msg),
    ) {
        Ok(verified) => assert!(!verified),
        Err(_) => {}
    }
    match wallet.verify_signed_message(&msg) {
        Ok(verified) => assert!(!verified),
        Err(_) => {}
    }
    match wallet.verify_encapsulated_message(&encapsulate_message(&msg)) {
        Ok(verified) => assert!(!verified),
        Err(_) => {}
    }
    msg.signature = Some(saved_signature);

    // verify success
    assert!(wallet
        .verify_message(
            &msg.message,
            &msg.meta.account,
            msg.meta.block as i32,
            &msg.meta.time,
            &signature_bytes(&msg)
        )
        .unwrap());
    assert!(wallet.verify_signed_message(&msg).unwrap());
    assert!(wallet
        .verify_encapsulated_message(&encapsulate_message(&msg))
        .unwrap());
}

// -- placeholders for cases that need a live chain ------------------------

/// Upgrade nathan to a lifetime member and observe the expiration change.
fn upgrade_nathan_account_on<R: wallet_api::remote::RemoteNode>(
    wallet: &mut WalletApi<R>,
) {
    use wallet_api::objects::JsonObject;

    let before = wallet.get_account("nathan").unwrap();
    assert!(!before.is_lifetime_member().unwrap());
    wallet
        .import_balance("nathan", &[NATHAN_WIF.to_string()], true)
        .unwrap();
    wallet.upgrade_account("nathan", true).unwrap();
    let after = wallet.get_account("nathan").unwrap();
    assert_ne!(
        before.field_string("membership_expiration_date").unwrap(),
        after.field_string("membership_expiration_date").unwrap()
    );
    assert!(after.is_lifetime_member().unwrap());
}

/// `cli/upgrade_nathan_account`: upgrade nathan to a lifetime member and
/// observe the membership expiration change.
#[test]
fn upgrade_nathan_account() {
    let (_node, mut wallet, _nathan_pub) = cli_fixture("upgrade_nathan_account");
    upgrade_nathan_account_on(&mut wallet);
}

/// `cli/create_new_account`: create `jmjatlanta` from a brain key, import its
/// key, and transfer CORE to it.
#[test]
fn create_new_account() {
    use wallet_api::remote::RemoteNode;

    let (_node, mut wallet, _nathan_pub) = cli_fixture("create_new_account");
    wallet.upgrade_account("nathan", true).unwrap();
    let bki = wallet.suggest_brain_key().unwrap();
    assert!(!bki.brain_priv_key.is_empty());
    wallet
        .create_account_with_brain_key(
            &bki.brain_priv_key,
            "jmjatlanta",
            "nathan",
            "nathan",
            true,
            false,
        )
        .unwrap();
    assert!(wallet.import_key("jmjatlanta", &bki.wif_priv_key).unwrap());
    wallet.save_wallet_file(&wallet_path("create_new_account")).unwrap();
    wallet
        .transfer(
            "nathan",
            "jmjatlanta",
            "10000",
            "1.3.0",
            "Here are some CORE token for your new account",
            true,
        )
        .unwrap();
    let created = wallet.get_account("jmjatlanta").unwrap();
    assert_eq!(created.name().unwrap(), "jmjatlanta");
    assert_eq!(
        wallet.remote.get_account_balances("jmjatlanta", &["1.3.0".to_string()])
            .unwrap()[0]
            .amount
            .get(),
        1_000_000_000
    );
}

/// `cli/uia_tests`: the user-issued asset lifecycle (create, issue,
/// override-transfer with signed memos, and reserve/burn).
#[test]
fn uia_tests() {
    use protocol::asset::asset::{Asset, Price};
    use protocol::asset::asset_ops::AssetOptions;

    let (_node, mut wallet, _nathan_pub) = cli_fixture("uia_tests");
    upgrade_nathan_account_on(&mut wallet);

    let mut options = AssetOptions::default();
    options.max_supply = fc_base::safe::Safe::new(1_000_000);
    options.flags = 0x40 | 0x2; // charge_market_fee | override_authority
    options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    let created = wallet
        .create_asset("nathan", "BOBCOIN", 4, options, None, true)
        .unwrap();
    assert!(created.transaction.operations.iter().any(|op| {
        matches!(op, Operation::AssetCreate(create) if create.symbol == "BOBCOIN")
    }));
    assert!(wallet.get_asset_name("BOBCOI").is_err());
    assert_eq!(wallet.get_asset_name("BOBCOIN").unwrap(), "BOBCOIN");
    assert_eq!(wallet.get_asset_symbol("BOBCOIN").unwrap(), "BOBCOIN");
    assert!(wallet.get_account_name("nath").is_err());
    assert_eq!(wallet.get_account_name("nathan").unwrap(), "nathan");
    assert_eq!(
        wallet.get_account_id("nathan").unwrap().to_string(),
        wallet.get_account("nathan").unwrap().id().unwrap()
    );
    let bobcoin_id = wallet.get_asset_id("BOBCOIN").unwrap().to_string();

    let balance = |wallet: &WalletApi<FixtureNode>, account: &str| -> i64 {
        wallet
            .list_account_balances(account)
            .unwrap()
            .iter()
            .find(|asset| asset.asset_id.to_string() == bobcoin_id)
            .map(|asset| asset.amount.get())
            .unwrap_or(0)
    };
    assert_eq!(balance(&wallet, "init0"), 0);

    wallet
        .issue_asset("init0", "3", "BOBCOIN", "new coin for you", true)
        .unwrap();
    assert_eq!(balance(&wallet, "init0"), 30_000);

    let test_bki = wallet.suggest_brain_key().unwrap();
    let memo = wallet
        .sign_memo("nathan", &test_bki.pub_key.to_base58(), "get back some coin")
        .unwrap();
    wallet
        .override_transfer(
            "nathan",
            "init0",
            "nathan",
            "1",
            "BOBCOIN",
            Some(memo.clone()),
            true,
        )
        .unwrap();
    assert_eq!(wallet.read_memo(&memo).unwrap(), "get back some coin");
    let memo2 = wallet
        .sign_memo(&test_bki.pub_key.to_base58(), "nathan", "another test")
        .unwrap();
    assert_eq!(wallet.read_memo(&memo2).unwrap(), "another test");
    assert!(wallet
        .sign_memo("non-exist-account-or-label", "nathan", "some text")
        .is_err());
    assert!(wallet
        .sign_memo("nathan", "non-exist-account-or-label", "some text")
        .is_err());
    assert_eq!(balance(&wallet, "init0"), 20_000);
    assert_eq!(balance(&wallet, "nathan"), 10_000);

    wallet.reserve_asset("nathan", "1", "BOBCOIN", true).unwrap();
    assert_eq!(balance(&wallet, "nathan"), 0);
}

/// Applied bitasset lifecycle: creation, option updates, fee pool, feed
/// producers and price feed publication (the first half of `mpa_tests`).
#[test]
fn mpa_tests() {
    use fc_base::variant::ToVariant;
    use protocol::asset::asset::{Asset, Price, Price as AssetPrice, PriceFeed};
    use protocol::asset::asset_ops::BitassetOptions;
    use protocol::asset::asset_ops::AssetOptions;
    use wallet_api::objects::JsonObject;

    let (_node, mut wallet, _) = cli_fixture("mpa_tests");
    wallet.upgrade_account("nathan", true).unwrap();

    let mut options = AssetOptions::default();
    options.max_supply = fc_base::safe::Safe::new(1_000_000);
    options.flags = 0x40 | 0x2;
    options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    wallet
        .create_asset("nathan", "BOBCOIN", 4, options.clone(), Some(BitassetOptions::default()), true)
        .unwrap();
    let bobcoin = wallet.get_asset("BOBCOIN").unwrap();
    assert_eq!(bobcoin.field("options").unwrap().get_object().unwrap().index("max_supply").unwrap().as_int64().unwrap(), 1_000_000);
    assert!(bobcoin.get("bitasset_data_id").is_some());

    options.max_supply = fc_base::safe::Safe::new(2_000_000);
    wallet.update_asset("BOBCOIN", None, options, true).unwrap();
    assert_eq!(wallet.get_asset("BOBCOIN").unwrap().field("options").unwrap().get_object().unwrap().index("max_supply").unwrap().as_int64().unwrap(), 2_000_000);

    let bit = wallet.get_bitasset_data("BOBCOIN").unwrap();
    assert_eq!(
        bit.get_object().unwrap().index("options").unwrap().get_object().unwrap()
            .index("feed_lifetime_sec").unwrap().as_uint64().unwrap(),
        86_400
    );
    let mut bit_opts = BitassetOptions::default();
    bit_opts.feed_lifetime_sec = 3600;
    wallet.update_bitasset("BOBCOIN", bit_opts, true).unwrap();
    assert_eq!(
        wallet.get_bitasset_data("BOBCOIN").unwrap().get_object().unwrap()
            .index("options").unwrap().get_object().unwrap()
            .index("feed_lifetime_sec").unwrap().as_uint64().unwrap(),
        3600
    );

    let dynamic_id = wallet.get_asset("BOBCOIN").unwrap()
        .get("dynamic_asset_data_id").unwrap().as_string().unwrap();
    let pool = |wallet: &WalletApi<FixtureNode>| -> i64 {
        wallet.get_object(&dynamic_id).unwrap().get_object().unwrap()
            .index("fee_pool").unwrap().as_int64().unwrap()
    };
    assert_eq!(pool(&wallet), 0);
    wallet.fund_asset_fee_pool("nathan", "BOBCOIN", "2", true).unwrap();
    assert_eq!(pool(&wallet), 200_000);
    wallet.claim_asset_fee_pool("BOBCOIN", "1", true).unwrap();
    assert_eq!(pool(&wallet), 100_000);

    wallet
        .update_asset_feed_producers("BOBCOIN", &["nathan".to_string()], true)
        .unwrap();
    let bit = wallet.get_bitasset_data("BOBCOIN").unwrap();
    assert_eq!(
        bit.get_object().unwrap().index("feeds").unwrap().get_array().unwrap().len(),
        1
    );
    assert!(bit.get_object().unwrap().index("current_feed").unwrap().get_object().unwrap()
        .index("settlement_price").unwrap().is_null());

    let usd = AssetId::new(1).unwrap();
    let core = AssetId::default();
    let feed = PriceFeed {
        settlement_price: AssetPrice::new(Asset::new(1, usd), Asset::new(2, core)),
        core_exchange_rate: AssetPrice::new(Asset::new(1, usd), Asset::new(1, core)),
        ..PriceFeed::default()
    };
    wallet.publish_asset_feed("nathan", "BOBCOIN", feed.clone(), true).unwrap();
    let current = wallet.get_bitasset_data("BOBCOIN").unwrap();
    let settlement = current.get_object().unwrap().index("current_feed").unwrap()
        .get_object().unwrap().index("settlement_price").unwrap().clone();
    assert!(settlement.identical(&feed.settlement_price.to_variant(wallet_api::objects::MAX_DEPTH).unwrap()));

    // Borrow the market-issued asset against core collateral.
    assert!(wallet.get_call_orders("BOBCOIN", 10).unwrap().is_empty());
    wallet.borrow_asset("nathan", "1", "BOBCOIN", "10", true).unwrap();
    let calls = wallet.get_call_orders("BOBCOIN", 10).unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].field("debt").unwrap().as_int64().unwrap(), 10_000);
    let bobcoin_balances: Vec<_> = wallet.list_account_balances("nathan").unwrap().into_iter()
        .filter(|asset| asset.asset_id.to_string() == "1.3.1")
        .collect();
    assert_eq!(bobcoin_balances.len(), 1);
    assert_eq!(bobcoin_balances[0].amount.get(), 10_000);

    let bobcoin_balance = |wallet: &WalletApi<FixtureNode>, account: &str| -> i64 {
        wallet.list_account_balances(account).unwrap().into_iter()
            .find(|asset| asset.asset_id.to_string() == "1.3.1")
            .map(|asset| asset.amount.get())
            .unwrap_or(0)
    };

    // Force-settle 0.2 BOBCOIN.
    assert!(wallet.get_settle_orders("BOBCOIN", 10).unwrap().is_empty());
    wallet.settle_asset("nathan", "0.2", "BOBCOIN", true).unwrap();
    assert_eq!(bobcoin_balance(&wallet, "nathan"), 8_000);
    let settles = wallet.get_settle_orders("BOBCOIN", 10).unwrap();
    assert_eq!(settles.len(), 1);
    assert_eq!(settles[0].field("balance").unwrap().get_object().unwrap()
        .index("amount").unwrap().as_int64().unwrap(), 2_000);

    // Transfer BOBCOIN via transfer2.
    wallet.transfer2("nathan", "init0", "0.5", "BOBCOIN", "", true).unwrap();
    assert_eq!(bobcoin_balance(&wallet, "nathan"), 3_000);
    assert_eq!(bobcoin_balance(&wallet, "init0"), 5_000);

    // Limit order creation, partial match and cancellation.
    let (init0_wif, _) = key_pair("INIT0 BRAIN");
    wallet.import_key("init0", &init0_wif).unwrap();
    assert!(wallet.get_limit_orders("BOBCOIN", "1.3.0", 10).unwrap().is_empty());
    wallet.sell_asset("nathan", "100", "1.3.0", "1", "BOBCOIN", 300, false, true).unwrap();
    let orders = wallet.get_limit_orders("BOBCOIN", "1.3.0", 10).unwrap();
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].field("for_sale").unwrap().as_int64().unwrap(), 100 * 100_000);
    let order_id = orders[0].field("id").unwrap().as_string().unwrap();

    wallet.sell_asset("init0", "0.1", "BOBCOIN", "1", "1.3.0", 200, true, true).unwrap();
    let orders = wallet.get_limit_orders("BOBCOIN", "1.3.0", 10).unwrap();
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].field("for_sale").unwrap().as_int64().unwrap(), 90 * 100_000);
    assert_eq!(bobcoin_balance(&wallet, "init0"), 4_000);
    assert_eq!(bobcoin_balance(&wallet, "nathan"), 4_000);

    wallet.cancel_order(&order_id, true).unwrap();
    assert!(wallet.get_limit_orders("BOBCOIN", "1.3.0", 10).unwrap().is_empty());
}

/// `cli/cli_vote_for_2_witnesses`: two approved witnesses gain votes from a
/// voter's stake, and the update operations appear in filtered account history.
#[test]
fn cli_vote_for_2_witnesses() {
    use wallet_api::objects::JsonObject;

    let (jmjatlanta_wif, jmjatlanta_pub) = key_pair("JMJATLANTA BRAIN");
    let init1_pub = public_key_from_secret(&derive_private_key("INIT1 BRAIN", 0).unwrap());
    let init2_pub = public_key_from_secret(&derive_private_key("INIT2 BRAIN", 0).unwrap());
    let (_node, mut wallet, _) = cli_fixture_with("vote_for_2_witnesses", |node| {
        node.with_account("1.2.1", "init1", &[init1_pub])
            .with_account("1.2.2", "init2", &[init2_pub])
            .with_account("1.2.30", "jmjatlanta", &[jmjatlanta_pub])
            .with_witness("1.6.1", "1.2.1", "1:1")
            .with_witness("1.6.2", "1.2.2", "1:2")
    });
    assert!(wallet.import_key("jmjatlanta", &jmjatlanta_wif).unwrap());

    // The C++ INVOKEs create_new_account and transfers 10000 CORE to the new account.
    wallet
        .transfer("nathan", "jmjatlanta", "10000", "1.3.0", "", true)
        .unwrap();
    assert_eq!(
        wallet.list_account_balances("jmjatlanta").unwrap()[0].amount.get(),
        1_000_000_000
    );

    let start1 = wallet.get_witness("init1").unwrap().field_u64("total_votes").unwrap();
    let start2 = wallet.get_witness("init2").unwrap().field_u64("total_votes").unwrap();

    wallet.vote_for_witness("jmjatlanta", "init1", true, true).unwrap();
    let middle1 = wallet.get_witness("init1").unwrap().field_u64("total_votes").unwrap();
    assert!(middle1 > start1, "voting for init1 must increase its votes");
    assert_eq!(wallet.get_witness("init2").unwrap().field_u64("total_votes").unwrap(), start2);

    wallet.vote_for_witness("jmjatlanta", "init2", true, true).unwrap();
    let last2 = wallet.get_witness("init2").unwrap().field_u64("total_votes").unwrap();
    assert!(last2 > start2, "voting for init2 must increase its votes");
    assert_eq!(wallet.get_witness("init1").unwrap().field_u64("total_votes").unwrap(), middle1);

    // `account_update_operation` has which() == 6.
    let history = wallet
        .get_account_history_by_operations("jmjatlanta", &[6], 0, 1)
        .unwrap();
    assert!(history.total_count >= 2);
    assert_eq!(history.result_count, 1);
    assert!(history.details[0]
        .description
        .contains("Update Account 'jmjatlanta'"));
    let output = format_result(
        "get_account_history_by_operations",
        &fc_base::variant::ToVariant::to_variant(&history, wallet_api::objects::MAX_DEPTH).unwrap(),
        &wallet,
    )
    .unwrap()
    .unwrap();
    assert!(output.contains("Update Account 'jmjatlanta'"));
}

/// `cli/cli_get_signed_transaction_signers`: a transfer signed by `test` is
/// recovered as exactly its key, and the key references name the account.
#[test]
fn cli_get_signed_transaction_signers() {
    let (test_wif, test_pub) = key_pair("TEST BRAIN");
    let (_node, mut wallet, _) = cli_fixture_with("signed-tx-signers", |node| {
        // The C++ registers "test" on chain; the fixture is seeded instead.
        node.with_account("1.2.30", "test", &[test_pub])
    });

    // The C++ INVOKEs upgrade_nathan_account here; the in-memory chain never
    // applies the upgrade, and nathan is already a lifetime member.

    // con.wallet_api_ptr->register_account(
    //    "test", test_bki.pub_key, test_bki.pub_key, "nathan", "nathan", 0, true
    // );
    // con.wallet_api_ptr->transfer("nathan", "test", "1000", "1.3.0", "", true);
    wallet
        .transfer("nathan", "test", "1000", "1.3.0", "", true)
        .unwrap();

    // BOOST_CHECK(con.wallet_api_ptr->import_key("test", test_bki.wif_priv_key));
    assert!(wallet.import_key("test", &test_wif).unwrap());
    wallet.save_wallet_file("").unwrap();

    // auto signed_trx = con.wallet_api_ptr->transfer("test", "nathan", "10", "1.3.0", "", true);
    let signed_trx = wallet
        .transfer("test", "nathan", "10", "1.3.0", "", true)
        .unwrap();

    // const auto &test_acc = con.wallet_api_ptr->get_account("test");
    let test_acc = wallet.get_account("test").unwrap();
    // flat_set<public_key_type> expected_signers = {test_bki.pub_key};
    let expected_signers: BTreeSet<PublicKeyType> = [test_pub].into_iter().collect();

    // auto signers = con.wallet_api_ptr->get_transaction_signers(signed_trx);
    // BOOST_CHECK(signers == expected_signers);
    let signers = wallet.get_transaction_signers(&signed_trx).unwrap();
    assert_eq!(signers, expected_signers);

    // vector<flat_set<account_id_type>> expected_key_refs{{test_acc.get_id(), test_acc.get_id()}};
    // (a flat_set keeps one copy of the id)
    // auto key_refs = con.wallet_api_ptr->get_key_references({expected_signers.begin(), expected_signers.end()});
    // BOOST_CHECK(key_refs == expected_key_refs);
    let keys: Vec<PublicKeyType> = expected_signers.iter().cloned().collect();
    let key_refs = wallet.get_key_references(&keys).unwrap();
    assert_eq!(key_refs, vec![vec![test_acc.id().unwrap()]]);
}

/// `cli/cli_set_voting_proxy`: setting a voting proxy changes the account's
/// `options.voting_account` on the applied chain state.
#[test]
fn cli_set_voting_proxy() {
    use wallet_api::objects::JsonObject;

    let (_node, mut wallet, _nathan_pub) = cli_fixture("set_voting_proxy");
    let bki = wallet.suggest_brain_key().unwrap();
    wallet
        .create_account_with_brain_key(
            &bki.brain_priv_key,
            "jmjatlanta",
            "nathan",
            "nathan",
            true,
            false,
        )
        .unwrap();
    let prior = wallet.get_account("jmjatlanta").unwrap();
    wallet.resync().unwrap();
    wallet
        .set_voting_proxy("jmjatlanta", Some("nathan"), true)
        .unwrap();
    let after = wallet.get_account("jmjatlanta").unwrap();
    let voting = |account: &wallet_api::objects::AccountObject| {
        account.get("options").and_then(|options| match options {
            fc_base::variant::Variant::Object(obj) => {
                obj.get("voting_account").and_then(|v| v.as_string().ok())
            }
            _ => None,
        })
    };
    let prior_voting = voting(&prior);
    let after_voting = voting(&after);
    assert_ne!(prior_voting, after_voting);
    assert_eq!(after_voting, Some("1.2.17".to_string()));
}

/// `cli/cli_confidential_tx_test`: blind transfers and range-proof mantissa
/// `cli/account_history_pagination`: 199 transfers plus account creation and
/// the initial transfer appear in history with unique operation ids.
#[test]
fn account_history_pagination() {
    use std::collections::BTreeSet;
    use wallet_api::remote::RemoteNode;

    let (_node, mut wallet, _nathan_pub) = cli_fixture("account_history_pagination");
    let bki = wallet.suggest_brain_key().unwrap();
    wallet
        .create_account_with_brain_key(
            &bki.brain_priv_key,
            "jmjatlanta",
            "nathan",
            "nathan",
            true,
            false,
        )
        .unwrap();
    wallet
        .transfer(
            "nathan",
            "jmjatlanta",
            "10000",
            "1.3.0",
            "Here are some CORE token for your new account",
            true,
        )
        .unwrap();
    for i in 1..=199 {
        wallet
            .transfer(
                "nathan",
                "jmjatlanta",
                &i.to_string(),
                "1.3.0",
                "Here are some CORE token for your new account",
                true,
            )
            .unwrap();
    }
    let history = wallet.get_account_history("jmjatlanta", 300).unwrap();
    assert_eq!(history.len(), 201);
    let ids: BTreeSet<String> = history
        .iter()
        .map(|entry| entry.op.id().unwrap())
        .collect();
    assert_eq!(ids.len(), history.len());
}

/// `cli/cli_multisig_transaction`: a 2-of-2 active authority is enforced on
/// broadcast and satisfied by two imported keys.
#[test]
fn cli_multisig_transaction() {
    use protocol::auth::account::AccountCreateOperation;
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::WeightType;
    use wallet_api::fixture::to_op_key;

    let (_, mut wallet, _) = cli_fixture("multisig_transaction");
    wallet.upgrade_account("nathan", true).unwrap();

    let brain = |text: &str| {
        let secret = derive_private_key(&normalize_brain_key(text), 0).unwrap();
        (private_key_to_wif(&secret), public_key_from_secret(&secret))
    };
    let (_wif1, pub1) = brain("MULTISIG OWNER KEY ONE");
    let (wif2, pub2) = brain("MULTISIG ACTIVE KEY TWO");
    let (wif3, pub3) = brain("MULTISIG ACTIVE KEY THREE");
    let (_wif4, pub4) = brain("MULTISIG MEMO KEY FOUR");

    let mut owner = Authority::with_threshold(1);
    owner.key_auths.insert(to_op_key(&pub1), WeightType::from(1u16));
    let mut active = Authority::with_threshold(2);
    active.key_auths.insert(to_op_key(&pub2), WeightType::from(1u16));
    active.key_auths.insert(to_op_key(&pub3), WeightType::from(1u16));
    let mut options = protocol::auth::account::AccountOptions::default();
    options.memo_key = to_op_key(&pub4);
    options.voting_account = AccountId::default();
    let nathan_id = wallet.get_account_id("nathan").unwrap();
    let create = AccountCreateOperation {
        fee: protocol::auth::compat::Asset::new(1_000_000, AssetId::default()),
        registrar: nathan_id,
        referrer: nathan_id,
        referrer_percent: 0,
        name: "cifer.test".to_string(),
        owner,
        active,
        options,
        ..Default::default()
    };
    let mut tx = SignedTransaction::default();
    tx.transaction.operations.push(Operation::AccountCreate(create));
    wallet.sign_transaction(tx, true).unwrap();
    let cifer = wallet.get_account("cifer.test").unwrap();
    assert_eq!(cifer.active_keys().unwrap().len(), 2);

    // Fund cifer.test: 10000 CORE = 1_000_000_000 raw units.
    wallet
        .transfer("nathan", "cifer.test", "10000", "1.3.0", "", true)
        .unwrap();

    let mut xfer = TransferOperation::default();
    xfer.from = AccountId::parse(&cifer.id().unwrap()).unwrap();
    xfer.to = nathan_id;
    xfer.amount = Asset::new(100_000_000, AssetId::default());
    xfer.fee = Asset::new(3_000_000, AssetId::default());
    let mut transfer_tx2 = SignedTransaction::default();
    transfer_tx2.transaction.operations.push(Operation::Transfer(xfer));

    // case1: TaPoS and expiration are filled in.
    transfer_tx2 = wallet.add_transaction_signature(transfer_tx2, false).unwrap();
    assert!(transfer_tx2.signatures.is_empty());
    assert!(transfer_tx2.transaction.expiration.sec_since_epoch() != 0
        || transfer_tx2.transaction.ref_block_num != 0);

    // case2: broadcast without signatures fails.
    assert!(matches!(
        wallet.broadcast_transaction(transfer_tx2.clone()),
        Err(WalletError::Assert(_))
    ));

    // case3: one of the two active keys is not enough.
    assert!(wallet.import_key("cifer.test", &wif2).unwrap());
    assert!(matches!(
        wallet.add_transaction_signature(transfer_tx2.clone(), true),
        Err(WalletError::Assert(_))
    ));

    // case4: re-signing does not add a duplicate signature.
    transfer_tx2 = wallet.add_transaction_signature(transfer_tx2, false).unwrap();
    assert_eq!(transfer_tx2.signatures.len(), 1);

    // case5: the second active key completes the authority.
    assert!(wallet.import_key("cifer.test", &wif3).unwrap());
    wallet
        .add_transaction_signature(transfer_tx2, true)
        .unwrap();
    let balances = wallet.list_account_balances("cifer.test").unwrap();
    assert_eq!(balances.len(), 1);
    assert_eq!(balances[0].amount.get(), 897_000_000);
}

/// `cli/cli_confidential_tx_test`: blind accounts, `transfer_to_blind`,
/// blind-to-blind transfers with uniform range-proof mantissa lengths,
/// receipt decryption and blind history.
#[test]
fn cli_confidential_tx_test() {

    let (_node, mut wallet, _) = cli_fixture("confidential_tx");
    let alice = wallet
        .create_blind_account("alice", "ALICE CONFIDENTIAL BRAIN KEY")
        .unwrap();
    let bob = wallet
        .create_blind_account("bob", "BOB CONFIDENTIAL BRAIN KEY")
        .unwrap();
    let nathan_blind = wallet
        .create_blind_account("nathan_blind", "NATHAN CONFIDENTIAL BRAIN KEY")
        .unwrap();
    assert_ne!(alice, bob);
    assert_ne!(alice, nathan_blind);
    assert_eq!(wallet.get_blind_accounts().len(), 3);

    wallet
        .import_balance("nathan", &[NATHAN_WIF.to_string()], true)
        .unwrap();
    wallet
        .transfer_to_blind(
            "nathan",
            "BTS",
            &[("nathan_blind".to_string(), "100000000".to_string())],
            true,
        )
        .unwrap();
    assert_eq!(
        wallet.get_blind_balances("nathan_blind").unwrap()[0].amount.get(),
        10_000_000_000_000
    );

    let to_list = [
        ("alice", "1000000", 100_000_000_000i64),
        ("bob", "10000", 1_000_000_000i64),
    ];
    let mut mantissas = Vec::new();
    let mut last_receipt = String::new();
    for (label, amount_text, expected) in to_list {
        let conf = wallet
            .blind_transfer_cpp("nathan_blind", label, amount_text, "BTS", true)
            .unwrap();
        assert_eq!(wallet.get_blind_balances(label).unwrap()[0].amount.get(), expected);
        let obj = conf.get_object().unwrap();
        let trx = obj.index("trx").unwrap().get_object().unwrap();
        let ops = trx.index("operations").unwrap().get_array().unwrap();
        let op = ops[0].get_array().unwrap();
        let blind_op = op[1].get_object().unwrap();
        for out in blind_op.index("outputs").unwrap().get_array().unwrap() {
            let proof_hex = out.get_object().unwrap()
                .index("range_proof").unwrap().as_string().unwrap();
            let mut proof = vec![0u8; proof_hex.len() / 2];
            fc_crypto::hex::from_hex(proof_hex.as_bytes(), &mut proof).unwrap();
            mantissas.push(proof[1]);
        }
        let outs = obj.index("outputs").unwrap().get_array().unwrap();
        last_receipt = outs[0].get_object().unwrap()
            .index("confirmation_receipt").unwrap().as_string().unwrap();
    }
    assert!(mantissas.iter().all(|m| *m == mantissas[0]), "{mantissas:?}");

    let received = wallet
        .receive_blind_transfer(&last_receipt, Some("nathan_blind"), Some("bob_receive"))
        .unwrap();
    assert_eq!(
        received.get_object().unwrap().index("amount").unwrap().get_object().unwrap()
            .index("amount").unwrap().as_int64().unwrap(),
        1_000_000_000
    );
    assert_eq!(wallet.blind_history("nathan_blind").len(), 5);
}

/// `cli/saving_keys_wallet_test`: an account's keys stay pending in the wallet
/// file until the account appears on chain, then the resync claims them.
#[test]
fn saving_keys_wallet_test() {
    const BRAIN_KEY: &str = "FICTIVE WEARY MINIBUS LENS HAWKIE MAIDISH MINTY GLYPH GYTE KNOT COCKSHY LENTIGO PROPS BIFORM KHUTBAH BRAZIL";

    // create_account_with_brain_key derives the active key as
    // derive(derive(brain, 0), 0): the first unused index is 0 because the
    // wallet only holds nathan's key.
    let normalized = normalize_brain_key(BRAIN_KEY);
    let owner = derive_private_key(&normalized, 0).unwrap();
    let active = derive_private_key(&private_key_to_wif(&owner), 0).unwrap();

    let (_node, mut wallet, _) = cli_fixture_with("saving-keys", |node| {
        // The chain would create account1 from the registration below; the
        // fixture is seeded up front with the key the wallet derives.
        node.with_account("1.2.30", "account1", &[public_key_from_secret(&active)])
    });
    let path = wallet.get_wallet_filename();

    // cli.con.wallet_api_ptr->import_balance( "nathan", cli.nathan_keys, true );
    // cli.con.wallet_api_ptr->upgrade_account( "nathan", true );
    wallet
        .import_balance("nathan", &[NATHAN_WIF.to_string()], true)
        .unwrap();
    wallet.upgrade_account("nathan", true).unwrap();
    // cli.con.wallet_api_ptr->create_account_with_brain_key(
    //    brain_key, "account1", "nathan", "nathan", true );
    // (the C++ last bool is broadcast; save_wallet defaults to true)
    wallet
        .create_account_with_brain_key(BRAIN_KEY, "account1", "nathan", "nathan", true, true)
        .unwrap();

    // BOOST_CHECK_NO_THROW( transfer( "nathan", "account1", "9000", "1.3.0", "", true ) );
    wallet
        .transfer("nathan", "account1", "9000", "1.3.0", "", true)
        .unwrap();

    // graphene::wallet::wallet_data wallet = fc::json::from_file( path );
    let saved = load_wallet_data(&path).unwrap();
    // BOOST_CHECK( wallet.extra_keys.size() == 1 ); // nathan
    assert_eq!(saved.extra_keys.len(), 1);
    // BOOST_CHECK( wallet.pending_account_registrations.size() == 1 ); // account1
    assert_eq!(saved.pending_account_registrations.len(), 1);
    // BOOST_CHECK( wallet.pending_account_registrations["account1"].size() == 2 );
    assert_eq!(saved.pending_account_registrations["account1"].len(), 2);

    // graphene::wallet::plain_keys pk = decrypt_keys( "supersecret", wallet.cipher_keys );
    // BOOST_CHECK( pk.keys.size() == 1 ); // nathan key
    let pk = PlainKeys::decrypt(&sha512(b"supersecret"), &saved.cipher_keys).unwrap();
    assert_eq!(pk.keys.len(), 1);

    // BOOST_CHECK( generate_block( cli.app1 ) );
    // The wallet claims the registration when the block arrives; the fixture
    // does not produce blocks, so resync and save explicitly.
    wallet.resync().unwrap();
    wallet.save_wallet_file("").unwrap();

    // wallet = fc::json::from_file( path );
    let saved = load_wallet_data(&path).unwrap();
    // BOOST_CHECK( wallet.extra_keys.size() == 2 ); // nathan + account1
    assert_eq!(saved.extra_keys.len(), 2);
    // BOOST_CHECK( wallet.pending_account_registrations.empty() );
    assert!(saved.pending_account_registrations.is_empty());

    // BOOST_CHECK_NO_THROW( transfer( "account1", "nathan", "1000", "1.3.0", "", true ) );
    wallet
        .transfer("account1", "nathan", "1000", "1.3.0", "", true)
        .unwrap();

    // pk = decrypt_keys( "supersecret", wallet.cipher_keys );
    // BOOST_CHECK( pk.keys.size() == 3 ); // nathan + account1 active + memo keys
    let pk = PlainKeys::decrypt(&sha512(b"supersecret"), &saved.cipher_keys).unwrap();
    assert_eq!(pk.keys.len(), 3);
}

/// `cli/cli_create_htlc`: an HTLC pair, object inspection, redemption and
/// operation-printer output.
#[test]
fn cli_create_htlc() {
    use fc_base::variant::{ToVariant, Variant};
    use protocol::asset::asset::{Asset, Price};
    use wallet_api::objects::JsonObject;
    use protocol::asset::asset_ops::AssetOptions;

    let (alice_wif, alice_pub) = key_pair("ALICE BRAIN");
    let (bob_wif, bob_pub) = key_pair("BOB BRAIN");
    let (_node, mut wallet, _) = cli_fixture_with("create_htlc", |node| {
        node.with_account("1.2.30", "alice", &[alice_pub])
            .with_account("1.2.31", "bob", &[bob_pub])
    });
    assert!(wallet.import_key("alice", &alice_wif).unwrap());
    assert!(wallet.import_key("bob", &bob_wif).unwrap());

    let mut options = AssetOptions::default();
    options.max_supply = fc_base::safe::Safe::new(1_000_000);
    options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    wallet
        .create_asset("nathan", "BOBCOIN", 5, options, None, true)
        .unwrap();
    wallet.transfer("nathan", "alice", "10000", "1.3.0", "", true).unwrap();
    wallet.transfer("nathan", "bob", "10000", "1.3.0", "", true).unwrap();
    wallet.issue_asset("bob", "5", "BOBCOIN", "", true).unwrap();

    let preimage = "My Secret";
    let hash_str = fc_crypto::hex::to_hex(&platform_crypto::sha256::Sha256::digest(preimage.as_bytes()));
    assert!(hash_str.starts_with("8a45f62f47"));

    wallet
        .htlc_create("alice", "bob", "3", "1.3.0", "SHA256", &hash_str, 9, 86400, "", true)
        .unwrap();
    let alice_hist = wallet.get_account_history("alice", 1).unwrap();
    let alice_htlc_id = match alice_hist[0].op.get("result") {
        Some(Variant::String(id)) => id.clone(),
        other => panic!("expected HTLC object id in history result, got {other:?}"),
    };
    assert_eq!(alice_htlc_id, "1.16.0");
    let alice_htlc = wallet.get_htlc(&alice_htlc_id).unwrap().unwrap();
    let transfer = alice_htlc.get_object().unwrap().index("transfer").unwrap().get_object().unwrap();
    assert_eq!(transfer.index("from").unwrap().as_string().unwrap(), "alice");
    assert_eq!(transfer.index("to").unwrap().as_string().unwrap(), "bob");
    assert_eq!(transfer.index("asset").unwrap().as_string().unwrap(), "BTS");
    assert_eq!(transfer.index("amount").unwrap().as_string().unwrap(), "3.00000");
    let lock = alice_htlc
        .get_object()
        .unwrap()
        .index("conditions")
        .unwrap()
        .get_object()
        .unwrap()
        .index("htlc_lock")
        .unwrap()
        .get_object()
        .unwrap();
    assert_eq!(lock.index("hash_algo").unwrap().as_string().unwrap(), "SHA256");
    assert_eq!(lock.index("preimage_hash").unwrap().as_string().unwrap(), hash_str);
    assert_eq!(lock.index("preimage_size").unwrap().as_uint64().unwrap(), 9);

    wallet
        .htlc_create("bob", "alice", "3", "BOBCOIN", "SHA256", &hash_str, 9, 86400, "", true)
        .unwrap();
    let bob_hist = wallet.get_account_history("bob", 1).unwrap();
    let bob_htlc_id = match bob_hist[0].op.get("result") {
        Some(Variant::String(id)) => id.clone(),
        other => panic!("expected HTLC object id in history result, got {other:?}"),
    };
    assert_eq!(bob_htlc_id, "1.16.1");
    let bob_htlc = wallet.get_htlc(&bob_htlc_id).unwrap().unwrap();
    let transfer = bob_htlc.get_object().unwrap().index("transfer").unwrap().get_object().unwrap();
    assert_eq!(transfer.index("asset").unwrap().as_string().unwrap(), "BOBCOIN");
    assert_eq!(transfer.index("amount").unwrap().as_string().unwrap(), "3.00000");

    wallet.htlc_redeem(&bob_htlc_id, "alice", preimage.as_bytes(), true).unwrap();
    wallet.htlc_redeem(&alice_htlc_id, "bob", preimage.as_bytes(), true).unwrap();
    assert!(wallet.get_htlc(&alice_htlc_id).unwrap().is_none());
    assert!(wallet.get_htlc(&bob_htlc_id).unwrap().is_none());
    assert_eq!(wallet.list_account_balances("alice").unwrap().iter()
        .find(|a| a.asset_id.to_string() == "1.3.1").unwrap().amount.get(), 300_000);
    assert_eq!(wallet.list_account_balances("bob").unwrap().iter()
        .find(|a| a.asset_id.to_string() == "1.3.0").unwrap().amount.get(), 1_000_300_000);

    // `operation_printer`: the SHA256 prefix appears in create/redemption history.
    let hist = wallet.get_account_history("alice", 10).unwrap();
    let printed = format_result(
        "get_account_history",
        &hist.to_variant(wallet_api::objects::MAX_DEPTH).unwrap(),
        &wallet,
    )
    .unwrap()
    .unwrap();
    assert!(printed.contains("SHA256 8a45f62f47"), "{printed}");
    assert!(printed.contains("preimage"), "{printed}");
}

/// `cli/cli_create_htlc_bsip64`: the HASH160 variant of the HTLC lifecycle.
#[test]
fn cli_create_htlc_bsip64() {
    use fc_base::variant::{ToVariant, Variant};
    use protocol::asset::asset::{Asset, Price};
    use wallet_api::objects::JsonObject;
    use protocol::asset::asset_ops::AssetOptions;

    let (alice_wif, alice_pub) = key_pair("ALICE64 BRAIN");
    let (bob_wif, bob_pub) = key_pair("BOB64 BRAIN");
    let (_node, mut wallet, _) = cli_fixture_with("create_htlc_bsip64", |node| {
        node.with_account("1.2.30", "alice", &[alice_pub])
            .with_account("1.2.31", "bob", &[bob_pub])
    });
    assert!(wallet.import_key("alice", &alice_wif).unwrap());
    assert!(wallet.import_key("bob", &bob_wif).unwrap());

    let mut options = AssetOptions::default();
    options.max_supply = fc_base::safe::Safe::new(1_000_000);
    options.core_exchange_rate = Price::new(
        Asset::new(2, AssetId::default()),
        Asset::new(1, AssetId::new(1).unwrap()),
    );
    wallet.create_asset("nathan", "BOBCOIN", 5, options, None, true).unwrap();
    wallet.transfer("nathan", "alice", "10000", "1.3.0", "", true).unwrap();
    wallet.transfer("nathan", "bob", "10000", "1.3.0", "", true).unwrap();
    wallet.issue_asset("bob", "5", "BOBCOIN", "", true).unwrap();

    let preimage = "My Super Long Secret that is larger than 50 charaters. How do I look?\n";
    let hash_str = fc_crypto::hex::to_hex(&platform_crypto::hash160::hash160(preimage.as_bytes()));
    assert!(hash_str.starts_with("620e4d5ba"));

    wallet.htlc_create("alice", "bob", "3", "1.3.0", "HASH160", &hash_str, 9, 86400, "", true).unwrap();
    let alice_hist = wallet.get_account_history("alice", 1).unwrap();
    let alice_htlc_id = match alice_hist[0].op.get("result") {
        Some(Variant::String(id)) => id.clone(),
        other => panic!("expected HTLC object id in history result, got {other:?}"),
    };
    let alice_htlc = wallet.get_htlc(&alice_htlc_id).unwrap().unwrap();
    let lock = alice_htlc
        .get_object()
        .unwrap()
        .index("conditions")
        .unwrap()
        .get_object()
        .unwrap()
        .index("htlc_lock")
        .unwrap()
        .get_object()
        .unwrap();
    assert_eq!(lock.index("hash_algo").unwrap().as_string().unwrap(), "HASH160");
    assert_eq!(lock.index("preimage_hash").unwrap().as_string().unwrap(), hash_str);

    wallet.htlc_redeem(&alice_htlc_id, "bob", preimage.as_bytes(), true).unwrap();
    let hist = wallet.get_account_history("bob", 10).unwrap();
    let printed = format_result(
        "get_account_history",
        &hist.to_variant(wallet_api::objects::MAX_DEPTH).unwrap(),
        &wallet,
    )
    .unwrap()
    .unwrap();
    assert!(printed.contains("HASH160 620e4d5ba"), "{printed}");
    assert!(printed.contains("with preimage"), "{printed}");
}

/// `cli/general_storage`: account storage maps written by custom operations.
#[test]
fn general_storage() {
    use std::collections::BTreeMap;
    use fc_base::variant::Variant;

    let (_node, mut wallet, _nathan_pub) = cli_fixture("general_storage");
    let mut kv = BTreeMap::new();
    kv.insert("key1".to_string(), Some("\"value1\"".to_string()));
    kv.insert("key2".to_string(), Some("\"value2\"".to_string()));
    wallet
        .account_store_map("nathan", "any", false, &kv, true)
        .unwrap();
    let map = wallet.get_account_storage("nathan", "any").unwrap();
    assert_eq!(map.len(), 2);
    let field = |entry: &Variant, name: &str| {
        match entry {
            Variant::Object(obj) => obj.get(name).cloned(),
            _ => None,
        }
    };
    assert_eq!(field(&map[0], "id").unwrap().as_string().unwrap(), "1.12.0");
    assert_eq!(field(&map[0], "account").unwrap().as_string().unwrap(), "1.2.17");
    assert_eq!(field(&map[0], "catalog").unwrap().as_string().unwrap(), "any");
    assert_eq!(field(&map[0], "key").unwrap().as_string().unwrap(), "key1");
    assert_eq!(field(&map[0], "value").unwrap().as_string().unwrap(), "value1");
    assert_eq!(field(&map[1], "id").unwrap().as_string().unwrap(), "1.12.1");
    assert_eq!(field(&map[1], "key").unwrap().as_string().unwrap(), "key2");
    assert_eq!(field(&map[1], "value").unwrap().as_string().unwrap(), "value2");

    let mut favs = BTreeMap::new();
    favs.insert("chocolate".to_string(), Some("null".to_string()));
    favs.insert("milk".to_string(), Some("null".to_string()));
    favs.insert("banana".to_string(), Some("null".to_string()));
    wallet
        .account_store_map("nathan", "favourites", false, &favs, true)
        .unwrap();
    let list = wallet.get_account_storage("nathan", "favourites").unwrap();
    assert_eq!(list.len(), 3);
    let keys: Vec<String> = list
        .iter()
        .map(|entry| field(entry, "key").unwrap().as_string().unwrap())
        .collect();
    assert_eq!(keys, vec!["banana", "chocolate", "milk"]);
    for (i, entry) in list.iter().enumerate() {
        assert_eq!(
            field(entry, "id").unwrap().as_string().unwrap(),
            format!("1.12.{}", i + 2)
        );
        assert_eq!(field(entry, "account").unwrap().as_string().unwrap(), "1.2.17");
        assert_eq!(field(entry, "catalog").unwrap().as_string().unwrap(), "favourites");
    }
}

/// `cli/cli_use_authorized_transfer`: a BSIP-40 custom authority lets bob
/// transfer alice's funds to charlie, enforced by restriction and signature.
#[test]
fn cli_use_authorized_transfer() {
    use protocol::auth::authority::Authority;
    use protocol::auth::compat::{Asset as CompatAsset, WeightType};
    use protocol::auth::custom_authority::{
        CustomAuthorityCreateOperation, FunctionType, Restriction, RestrictionArgument,
    };
        use fc_io::varint::UnsignedInt;
    use wallet_api::fixture::to_op_key;

    let (node, mut wallet, _) = cli_fixture("use_authorized_transfer");
    wallet.upgrade_account("nathan", true).unwrap();

    let brain = |text: &str| {
        let secret = derive_private_key(&normalize_brain_key(text), 0).unwrap();
        (private_key_to_wif(&secret), public_key_from_secret(&secret))
    };
    let (alice_wif, alice_pub) = brain("AUTHORIZED ALICE");
    let (bob_wif, bob_pub) = brain("AUTHORIZED BOB");
    let (charlie_wif, charlie_pub) = brain("AUTHORIZED CHARLIE");

    wallet
        .register_account("alice", alice_pub, alice_pub, "nathan", "nathan", 0, true)
        .unwrap();
    wallet
        .register_account("bob", bob_pub, bob_pub, "nathan", "nathan", 0, true)
        .unwrap();
    wallet
        .register_account("charlie", charlie_pub, charlie_pub, "nathan", "nathan", 0, true)
        .unwrap();
    wallet
        .transfer("nathan", "alice", "450000", "1.3.0", "", true)
        .unwrap();
    assert!(wallet.import_key("alice", &alice_wif).unwrap());
    let alice_id = wallet.get_account_id("alice").unwrap();
    let bob_id = wallet.get_account_id("bob").unwrap();
    let charlie_id = wallet.get_account_id("charlie").unwrap();

    // Alice authorizes Bob to transfer to Charlie only.
    let mut ca_auth = Authority::with_threshold(1);
    ca_auth
        .account_auths
        .insert(bob_id, WeightType::from(1u16));
    let ca = CustomAuthorityCreateOperation {
        fee: CompatAsset::new(100_000, AssetId::default()),
        account: alice_id,
        enabled: true,
        operation_type: UnsignedInt(0), // transfer_operation
        auth: ca_auth,
        restrictions: vec![Restriction::new(
            UnsignedInt(2), // transfer_operation::to
            FunctionType::Eq,
            RestrictionArgument::Account(charlie_id),
        )],
        ..Default::default()
    };
    let alice_handle = wallet.begin_builder_transaction();
    wallet.add_operation_to_builder_transaction(alice_handle, Operation::CustomAuthorityCreate(ca));
    let ca_fee = wallet
        .set_fees_on_builder_transaction(alice_handle, "BTS")
        .unwrap();
    let signed = wallet
        .sign_builder_transaction2(alice_handle, &[], true)
        .unwrap();
    assert_eq!(signed.signatures.len(), 1);
    assert_eq!(
        wallet.get_transaction_signers(&signed).unwrap(),
        BTreeSet::from([alice_pub])
    );

    // Both wallets share the same node state (created after the custom authority).
    let mut bob_wallet = WalletApi::new(WalletData::default(), wallet.remote.clone()).unwrap();
    bob_wallet.set_wallet_filename(&wallet_path("use_authorized_transfer_bob"));
    bob_wallet.set_password("supersecret").unwrap();
    bob_wallet.unlock("supersecret").unwrap();
    assert!(bob_wallet.import_key("bob", &bob_wif).unwrap());

    let transfer_amount = Asset::new(123 * 100_000, AssetId::default());
    let mut xfer = TransferOperation::default();
    xfer.from = alice_id;
    xfer.to = charlie_id;
    xfer.amount = transfer_amount;
    let bob_handle = bob_wallet.begin_builder_transaction();
    bob_wallet.add_operation_to_builder_transaction(bob_handle, Operation::Transfer(xfer));
    let transfer_fee = bob_wallet
        .set_fees_on_builder_transaction(bob_handle, "BTS")
        .unwrap();
    let signed = bob_wallet
        .sign_builder_transaction2(bob_handle, &[bob_pub], true)
        .unwrap();
    assert_eq!(signed.signatures.len(), 1);
    assert_eq!(
        bob_wallet.get_transaction_signers(&signed).unwrap(),
        BTreeSet::from([bob_pub])
    );

    let charlie_balances = wallet.list_account_balances("charlie").unwrap();
    assert_eq!(charlie_balances.len(), 1);
    assert_eq!(charlie_balances[0].amount.get(), transfer_amount.amount.get());
    assert!(wallet.list_account_balances("bob").unwrap().is_empty());
    let alice_balances = wallet.list_account_balances("alice").unwrap();
    assert_eq!(alice_balances.len(), 1);
    assert_eq!(
        alice_balances[0].amount.get(),
        450_000 * 100_000 - transfer_amount.amount.get() - ca_fee.amount.get()
            - transfer_fee.amount.get()
    );
    let _ = (charlie_wif, to_op_key(&bob_pub));
}

/// `cli/cli_broadcast_transaction_synchronous`: a synchronous broadcast
/// returns a confirmation; an expired transaction is rejected.
#[test]
fn cli_broadcast_transaction_synchronous() {
    use wallet_api::objects::JsonObject;

    let (_node, mut wallet, _) = cli_fixture("broadcast_transaction_synchronous");
    wallet
        .import_balance("nathan", &[NATHAN_WIF.to_string()], true)
        .unwrap();
    let included = wallet
        .transfer("nathan", "committee-account", "1", "1.3.0", "", false)
        .unwrap();
    let head_before = wallet.head_block().unwrap().number;

    let confirmation = wallet
        .broadcast_transaction_synchronous(included.clone())
        .unwrap();
    let obj = confirmation.get_object().unwrap();
    assert_eq!(
        obj.index("id").unwrap().as_string().unwrap(),
        wallet.get_transaction_id(&included).unwrap()
    );
    assert_eq!(
        obj.index("block_num").unwrap().as_uint64().unwrap(),
        (head_before + 1) as u64
    );
    assert_eq!(wallet.head_block().unwrap().number, head_before + 1);
    let trx = obj.index("trx").unwrap().get_object().unwrap();
    assert_eq!(
        trx.index("operations").unwrap().get_array().unwrap().len(),
        trx.index("operation_results").unwrap().get_array().unwrap().len()
    );

    // A transaction whose expiration is in the past never gets a confirmation.
    let mut expired = wallet
        .transfer("nathan", "committee-account", "2", "1.3.0", "", false)
        .unwrap();
    expired.transaction.expiration =
        protocol::ops::common::TimePointSec::new(head_before.saturating_sub(1));
    let error = wallet
        .broadcast_transaction_synchronous(expired)
        .unwrap_err();
    assert!(format!("{error}").contains("tx_expired"), "{error}");
}
