//! Port of `tests/tests/custom_authority_tests.cpp`.
//!
//! The C++ tests sign transactions with specific keys and push them with the
//! full check mask, so they use [`DatabaseFixture::push_transaction_with`] with
//! skip flags `0` rather than the fixture's default `~0`.

use chain_core::custom_authority::CustomAuthorityIndex;
use chain_core::database::ChainError;
use chain_core::global::GlobalPropertyObject;
use chain_core::helpers::UnsignedIntValue;
use fc_io::varint::UnsignedInt;
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use protocol::auth::custom_authority::{
    CustomAuthorityCreateOperation, CustomAuthorityUpdateOperation, FunctionType, Restriction,
    RestrictionArgument,
};
use protocol::core::operations::Operation;
use protocol::ops::transfer::TransferOperation;
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;

/// `db.modify(global_property_id_type()(db), ...)`: enable the custom
/// authority configuration.
fn set_custom_authority_options(fixture: &mut DatabaseFixture) {
    fixture
        .db
        .modify::<GlobalPropertyObject, _>(
            GlobalPropertyObject::default().base.id,
            |global| {
                global.parameters.extensions.value.custom_authority_options = Some(
                    protocol::chain_params::chain_parameters::CustomAuthorityOptions::default(),
                );
            },
        )
        .unwrap();
}

/// `generate_blocks(HARDFORK_BSIP_40_TIME); generate_blocks(5);` plus the
/// global configuration the custom authority tests set directly.
fn enable_custom_authorities(fixture: &mut DatabaseFixture) {
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_40_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_blocks(5);
    set_custom_authority_options(fixture);
}

/// `EXPECT_EXCEPTION_STRING(S, E)`: the error detail contains `expected`.
fn expect_exception_string(
    expected: &str,
    result: Result<impl std::fmt::Debug, ChainError>,
) -> ChainError {
    match result {
        Ok(value) => panic!(
            "Expected exception with string {expected}, but no exception thrown: {value:?}"
        ),
        Err(error) => {
            let text = match &error {
                ChainError::Exception(exception) => exception.to_detail_string(),
                other => other.to_string(),
            };
            assert!(
                text.contains(expected),
                "Did not find expected string {expected} in exception: {text}"
            );
            error
        }
    }
}

/// `sign(trx, key); PUSH_TX(db, trx, 0)`.
fn push_signed(
    fixture: &mut DatabaseFixture,
    operations: Vec<Operation>,
    key: &platform_crypto::ecc::PrivateKey,
) -> Result<protocol::core::transaction::ProcessedTransaction, ChainError> {
    fixture.trx_clear();
    fixture.trx.operations = operations;
    fixture.sign(key);
    fixture.push_transaction_with(0)
}

/// `trx.expiration += seconds`, which gives a repeated operation set a new
/// transaction id.
fn bump_expiration(fixture: &mut DatabaseFixture, seconds: u32) {
    fixture.trx.expiration = chain_core::helpers::TimePointSec::new(
        fixture.trx.expiration.sec_since_epoch() + seconds,
    );
}

/// `by_account_custom` first entry of `account`'s authorities for an
/// operation type.
fn first_custom_authority_id(
    fixture: &DatabaseFixture,
    account: AccountId,
    operation_type: u64,
) -> protocol::types::ids::CustomAuthorityId {
    let index = fixture
        .db
        .get_index_type::<CustomAuthorityIndex>()
        .unwrap();
    let prefix = (
        account,
        UnsignedIntValue::new(operation_type),
        true,
        ObjectIdType::default(),
    );
    let ((_, _, _, id), _) = index
        .indices()
        .by_account_custom
        .range(prefix..)
        .next()
        .expect("the account has a custom authority");
    protocol::types::ids::CustomAuthorityId::from_object_id(*id).unwrap()
}

/// `custom_authority_tests/custom_auths_unsupported_operations_test`: a custom
/// authority cannot be created for the virtual `fill_order` operation.
#[test]
fn custom_auths_unsupported_operations_test() {
    use parity_vectors::actors;

    let mut fixture = DatabaseFixture::for_test(
        "custom_auths_unsupported_operations_test",
        "custom_authority_tests",
    );
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob);
    fixture
        .fund(alice.id, protocol::asset::asset::Asset::new(1000 * 100_000, AssetId::default()))
        .unwrap();
    fixture
        .fund(bob.id, protocol::asset::asset::Asset::new(1000 * 100_000, AssetId::default()))
        .unwrap();

    let mut op = CustomAuthorityCreateOperation::default();
    op.account = alice.id;
    op.auth.account_auths.insert(bob.id, 1);
    op.auth.weight_threshold = 1;
    op.enabled = true;
    op.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    op.operation_type = UnsignedInt(4); // fill_order_operation, a virtual operation
    // fill_order_operation::account_id is its second member.
    op.restrictions = vec![Restriction::new(
        UnsignedInt(1),
        FunctionType::Eq,
        RestrictionArgument::Account(AccountId::new(0).unwrap()),
    )];
    let key = alice.private_key.clone();
    assert!(push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(op)], &key).is_err());
}

/// `custom_authority_tests/custom_auths`: Bob may transfer from Alice's account
/// only within the restrictions she publishes, and loses that power when she
/// deletes the authority.
#[test]
fn custom_auths() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::auth::custom_authority::CustomAuthorityDeleteOperation;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("custom_auths", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob);
    for who in [alice.id, bob.id] {
        fixture
            .fund(who, Asset::new(1000 * PRECISION, AssetId::default()))
            .unwrap();
    }

    // Bob is authorized to transfer from Alice's account amounts below 100
    // CORE, only in the core asset. Not yet published.
    let mut op = CustomAuthorityCreateOperation::default();
    op.account = alice.id;
    op.auth.account_auths.insert(bob.id, 1);
    op.auth.weight_threshold = 1;
    op.enabled = true;
    op.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    op.operation_type = UnsignedInt(0); // transfer_operation
    op.restrictions = vec![Restriction::new(
        UnsignedInt(3), // transfer_operation::amount
        FunctionType::Attr,
        RestrictionArgument::VectorRestriction(vec![
            Restriction::new(
                UnsignedInt(0), // asset::amount
                FunctionType::Lt,
                RestrictionArgument::Int64(100 * PRECISION),
            ),
            Restriction::new(
                UnsignedInt(1), // asset::asset_id
                FunctionType::Eq,
                RestrictionArgument::Asset(AssetId::default()),
            ),
        ]),
    )];
    assert_eq!(Restriction::restriction_count_of(&op.restrictions), 3);

    let mut top = TransferOperation::default();
    top.to = bob.id;
    top.from = alice.id;
    top.amount = Asset::new(99 * PRECISION, AssetId::default());
    let bob_key = bob.private_key.clone();
    let alice_key = alice.private_key.clone();

    // No custom auth yet: Bob's transfer is rejected as missing Alice's
    // active authority.
    let error = push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key)
        .expect_err("without a custom authority Bob cannot transfer from Alice");
    assert_eq!(
        error.code(),
        protocol::ops::exceptions::ProtocolExceptionKind::TxMissingActiveAuth.code()
    );

    // Alice publishes the custom authority.
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(op.clone())], &alice_key)
        .unwrap();
    let auth_id = first_custom_authority_id(&fixture, alice.id, 0);

    // Bob may now transfer 99.
    push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key).unwrap();

    // 100 exceeds the authorized amount: the rejection path is reported.
    let mut top100 = top.clone();
    top100.amount = Asset::new(100 * PRECISION, AssetId::default());
    expect_exception_string(
        "\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top100.clone())], &bob_key),
    );

    // Alice updates the authority so that exactly 100 is authorized.
    let mut uop = CustomAuthorityUpdateOperation::default();
    uop.account = alice.id;
    uop.authority_to_update = auth_id;
    uop.restrictions_to_remove.insert(0);
    let mut updated = op.restrictions[0].clone();
    if let RestrictionArgument::VectorRestriction(inner) = &mut updated.argument {
        inner[0].restriction_type = UnsignedInt(FunctionType::Eq.value() as u64);
    }
    uop.restrictions_to_add = vec![updated.clone()];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityUpdate(uop.clone())], &alice_key)
        .unwrap();
    assert_eq!(
        fixture
            .db
            .get::<chain_core::custom_authority::CustomAuthorityObject>(auth_id.to_object_id())
            .unwrap()
            .get_restrictions(),
        uop.restrictions_to_add
    );

    // 99 is now rejected; exactly 100 passes.
    bump_expiration(&mut fixture, 5);
    expect_exception_string(
        "\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key),
    );
    push_signed(&mut fixture, vec![Operation::Transfer(top100.clone())], &bob_key).unwrap();
    fixture.generate_block();

    // There is no limit on the number of transfers.
    bump_expiration(&mut fixture, 5);
    push_signed(&mut fixture, vec![Operation::Transfer(top100.clone())], &bob_key).unwrap();

    // Alice revokes the authority.
    let dop = CustomAuthorityDeleteOperation {
        account: alice.id,
        authority_to_delete: auth_id,
        ..CustomAuthorityDeleteOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityDelete(dop)], &alice_key).unwrap();

    // Bob's transfer is rejected again.
    assert!(push_signed(&mut fixture, vec![Operation::Transfer(top100)], &bob_key).is_err());
}

/// `custom_authority_tests/multiple_transfer_custom_auths`: two authorities on
/// Alice's account, one for Bob transferring to Charlie and one for Charlie
/// transferring to Diana, checked through the rejection paths.
#[test]
fn multiple_transfer_custom_auths() {
    use chain_core::custom_authority::CustomAuthorityObject;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::auth::custom_authority::CustomAuthorityDeleteOperation;
    use protocol::types::ids::CustomAuthorityId;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture =
        DatabaseFixture::for_test("multiple_transfer_custom_auths", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob, charlie, diana);
    for who in [alice.id, bob.id] {
        fixture
            .fund(who, Asset::new(1000 * PRECISION, AssetId::default()))
            .unwrap();
    }

    let mut bob_to_charlie = TransferOperation::default();
    bob_to_charlie.to = charlie.id;
    bob_to_charlie.from = alice.id;
    bob_to_charlie.amount = Asset::new(100 * PRECISION, AssetId::default());
    let mut bob_to_diana = TransferOperation::default();
    bob_to_diana.to = diana.id;
    bob_to_diana.from = alice.id;
    bob_to_diana.amount = Asset::new(60 * PRECISION, AssetId::default());
    let mut charlie_to_diana = TransferOperation::default();
    charlie_to_diana.to = diana.id;
    charlie_to_diana.from = alice.id;
    charlie_to_diana.amount = Asset::new(25 * PRECISION, AssetId::default());

    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let charlie_key = charlie.private_key.clone();

    // Nobody is authorized yet.
    for (op, key) in [
        (bob_to_charlie.clone(), &bob_key),
        (bob_to_diana.clone(), &bob_key),
        (charlie_to_diana.clone(), &charlie_key),
    ] {
        let error = push_signed(&mut fixture, vec![Operation::Transfer(op)], key)
            .expect_err("without a custom authority the transfer is not authorized");
        assert_eq!(
            error.code(),
            protocol::ops::exceptions::ProtocolExceptionKind::TxMissingActiveAuth.code()
        );
    }

    // Bob may transfer from Alice's account to Charlie.
    let alice_to_charlie = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(0),
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(bob.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![Restriction::new(
            UnsignedInt(2), // transfer_operation::to
            FunctionType::Eq,
            RestrictionArgument::Account(charlie.id),
        )],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(
        &mut fixture,
        vec![Operation::CustomAuthorityCreate(alice_to_charlie)],
        &alice_key,
    )
    .unwrap();
    let bob_authority = first_custom_authority_id(&fixture, alice.id, 0);

    // Bob to Charlie now succeeds.
    push_signed(&mut fixture, vec![Operation::Transfer(bob_to_charlie.clone())], &bob_key)
        .unwrap();

    // Bob to Diana does not: the rejection path names Bob's authority.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(bob_to_diana.clone())], &charlie_key),
    );

    // Charlie to Diana does not either, before Charlie's authority exists.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(charlie_to_diana.clone())], &charlie_key),
    );

    // Generate a block so that the re-used transactions have new ids.
    fixture.generate_block();

    // Charlie may transfer from Alice's account to Diana.
    let alice_to_diana = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(0),
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(charlie.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![Restriction::new(
            UnsignedInt(2),
            FunctionType::Eq,
            RestrictionArgument::Account(diana.id),
        )],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(
        &mut fixture,
        vec![Operation::CustomAuthorityCreate(alice_to_diana)],
        &alice_key,
    )
    .unwrap();

    // Alice now has two authorities, and the second one authorizes Charlie.
    let index = fixture.db.get_index_type::<CustomAuthorityIndex>().unwrap();
    let prefix = (alice.id, UnsignedIntValue::new(0), true, ObjectIdType::default());
    let ids: Vec<ObjectIdType> = index
        .indices()
        .by_account_custom
        .range(prefix..)
        .take_while(|((candidate, _, _, _), _)| *candidate == alice.id)
        .map(|(_, id)| *id)
        .collect();
    assert_eq!(ids.len(), 2);
    let mut charlie_authority = None;
    for id in ids {
        let ca = fixture.db.get::<CustomAuthorityObject>(id).unwrap();
        assert_eq!(ca.auth.account_auths.len(), 1);
        if ca.auth.account_auths.iter().any(|(account, _)| *account == charlie.id) {
            charlie_authority = Some(CustomAuthorityId::from_object_id(id).unwrap());
            break;
        }
    }
    let charlie_authority = charlie_authority.expect("Charlie has an authority");

    // Charlie to Diana now succeeds.
    push_signed(&mut fixture, vec![Operation::Transfer(charlie_to_diana.clone())], &charlie_key)
        .unwrap();

    // Bob to Charlie still succeeds.
    bump_expiration(&mut fixture, 5);
    push_signed(&mut fixture, vec![Operation::Transfer(bob_to_charlie.clone())], &bob_key)
        .unwrap();

    // Bob to Diana still fails, naming Bob's authority.
    let error = expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(bob_to_diana.clone())], &bob_key),
    );
    let text = match &error {
        ChainError::Exception(exception) => exception.to_detail_string(),
        other => other.to_string(),
    };
    assert!(text.contains(&bob_authority.to_object_id().to_string()));

    // Another block, then Alice revokes Bob's authority.
    fixture.generate_block();
    push_signed(
        &mut fixture,
        vec![Operation::CustomAuthorityDelete(CustomAuthorityDeleteOperation {
            account: alice.id,
            authority_to_delete: bob_authority,
            ..CustomAuthorityDeleteOperation::default()
        })],
        &alice_key,
    )
    .unwrap();

    // Bob to Charlie fails now, naming Charlie's authority.
    bump_expiration(&mut fixture, 5);
    let error = expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(bob_to_charlie.clone())], &bob_key),
    );
    let text = match &error {
        ChainError::Exception(exception) => exception.to_detail_string(),
        other => other.to_string(),
    };
    assert!(text.contains(&charlie_authority.to_object_id().to_string()));

    // Charlie to Diana still succeeds.
    bump_expiration(&mut fixture, 5);
    push_signed(&mut fixture, vec![Operation::Transfer(charlie_to_diana.clone())], &charlie_key)
        .unwrap();

    // Bob to Diana fails with no rejected custom authority: none applies.
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::Transfer(bob_to_diana)], &bob_key),
    );
}

/// `custom_authority_tests/authorized_trader_custom_auths`: Bob may place and
/// cancel limit orders for Alice but not transfer out of her account; Alice
/// keeps her own authority and can disable Bob's.
#[test]
fn authorized_trader_custom_auths() {
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::market::{LimitOrderCancelOperation, LimitOrderCreateOperation};
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::{LimitOrderId, AssetId};
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{publish_feed, update_feed_producers};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_trader_custom_auths", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, feedproducer);
    let bitusd = fixture
        .create_bitasset("USDBIT", feedproducer.id, 100, IssuerPermissions::CHARGE_MARKET_FEE, 2, AssetId::default(), Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    fixture.generate_block();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut feed = PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    feed.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, AssetId::default()));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut fixture, bitusd, feedproducer.id, &feed, None);

    actors!(fixture, alice, bob, charlie, diana);
    fixture.fund(alice.id, Asset::new(5000 * PRECISION, AssetId::default())).unwrap();
    fixture.fund(bob.id, Asset::new(100 * PRECISION, AssetId::default())).unwrap();
    let _ = (charlie, diana);

    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();

    fixture.set_expiration();
    let mut buy_order = LimitOrderCreateOperation::default();
    buy_order.seller = alice.id;
    buy_order.amount_to_sell = Asset::new(59, AssetId::default());
    buy_order.min_to_receive = Asset::new(7, bitusd);

    // Bob is not authorized to trade with Alice's account.
    let error = push_signed(&mut fixture, vec![Operation::LimitOrderCreate(buy_order.clone())], &bob_key)
        .expect_err("Bob has no trading authority yet");
    assert_eq!(
        error.code(),
        protocol::ops::exceptions::ProtocolExceptionKind::TxMissingActiveAuth.code()
    );
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::LimitOrderCreate(buy_order.clone())], &bob_key),
    );

    // Alice authorizes Bob to place limit orders.
    let mut authorize_create = CustomAuthorityCreateOperation::default();
    authorize_create.account = alice.id;
    authorize_create.auth.account_auths.insert(bob.id, 1);
    authorize_create.auth.weight_threshold = 1;
    authorize_create.enabled = true;
    authorize_create.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize_create.operation_type = UnsignedInt(1); // limit_order_create
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize_create)], &alice_key)
        .unwrap();
    let auth_id = first_custom_authority_id(&fixture, alice.id, 1);

    // And to cancel them.
    let mut authorize_cancel = CustomAuthorityCreateOperation::default();
    authorize_cancel.account = alice.id;
    authorize_cancel.auth.account_auths.insert(bob.id, 1);
    authorize_cancel.auth.weight_threshold = 1;
    authorize_cancel.enabled = true;
    authorize_cancel.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize_cancel.operation_type = UnsignedInt(2); // limit_order_cancel
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize_cancel)], &alice_key)
        .unwrap();

    fixture.generate_block();

    // Bob creates the limit order for Alice.
    let processed = push_signed(&mut fixture, vec![Operation::LimitOrderCreate(buy_order.clone())], &bob_key)
        .unwrap();
    let order_id = match processed.operation_results[0] {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        ref other => panic!("expected an object id, got {other:?}"),
    };

    // Bob cancels it for Alice.
    let cancel = LimitOrderCancelOperation {
        fee_paying_account: alice.id,
        order: LimitOrderId::from_object_id(order_id).unwrap(),
        ..LimitOrderCancelOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::LimitOrderCancel(cancel)], &bob_key).unwrap();

    // Bob cannot transfer out of Alice's account.
    let mut top = TransferOperation::default();
    top.to = bob.id;
    top.from = alice.id;
    top.amount = Asset::new(99 * PRECISION, AssetId::default());
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &bob_key),
    );

    fixture.generate_block();

    // Alice still has her own authority.
    bump_expiration(&mut fixture, 5);
    push_signed(&mut fixture, vec![Operation::LimitOrderCreate(buy_order.clone())], &alice_key)
        .unwrap();

    // Alice disables the authority to create limit orders.
    let mut disable = CustomAuthorityUpdateOperation::default();
    disable.account = alice.id;
    disable.authority_to_update = auth_id;
    disable.new_enabled = Some(false);
    push_signed(&mut fixture, vec![Operation::CustomAuthorityUpdate(disable)], &alice_key)
        .unwrap();

    fixture.generate_block();

    // Bob's creation is rejected again.
    bump_expiration(&mut fixture, 5);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::LimitOrderCreate(buy_order)], &bob_key),
    );
}

/// `custom_authority_tests/authorized_restricted_trading_key`: a key
/// authorized to trade ACOINs for BCOINs (in either direction) through a
/// logical-OR custom authority.
#[test]
fn authorized_restricted_trading_key() {
    use chain_core::market::LimitOrderObject;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::{Asset, Price};
    use protocol::core::operations::AssetIssueOperation;
    use protocol::asset::market::{LimitOrderCancelOperation, LimitOrderCreateOperation};
    use protocol::auth::custom_authority::CustomAuthorityCreateOperation;
    use protocol::types::ids::{AssetId, LimitOrderId};
    use protocol::types::permissions::{
        IssuerPermissions, DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
    };

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture =
        DatabaseFixture::for_test("authorized_restricted_trading_key", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, assetissuer, alice);
    fixture
        .fund(alice.id, Asset::new(5000 * PRECISION, AssetId::default()))
        .unwrap();
    let alice_key = alice.private_key.clone();
    let issuer_key = assetissuer.private_key.clone();

    // A key that can be authorized: it need not belong to an account.
    let some_private_key = keys::generate_private_key("some key");
    let some_public_key = keys::public_key_of(&some_private_key);

    upgrade_to_lifetime_member(&mut fixture, assetissuer.id);
    let mut coin = |fixture: &mut DatabaseFixture, name: &str| {
        fixture
            .create_user_issued_asset_with(
                name,
                assetissuer.id,
                DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
                Price::new(
                    Asset::new(1, AssetId::new(1).unwrap()),
                    Asset::new(1, AssetId::default()),
                ),
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap()
    };
    let acoin1 = coin(&mut fixture, "ACOIN1");
    let bcoin1 = coin(&mut fixture, "BCOIN1");
    let bcoin2 = coin(&mut fixture, "BCOIN2");
    let bcoin3 = coin(&mut fixture, "BCOIN3");
    let ccoin1 = coin(&mut fixture, "CCOIN1");
    fixture.generate_block();

    // The issuer gives Alice 1000 A1, 2000 B1 and 2000 C1 in one transaction.
    let issue = |amount: Asset| AssetIssueOperation {
        issuer: assetissuer.id,
        asset_to_issue: amount,
        issue_to_account: alice.id,
        ..AssetIssueOperation::default()
    };
    push_signed(
        &mut fixture,
        vec![
            Operation::AssetIssue(issue(Asset::new(1000, acoin1))),
            Operation::AssetIssue(issue(Asset::new(2000, bcoin1))),
            Operation::AssetIssue(issue(Asset::new(2000, ccoin1))),
        ],
        &issuer_key,
    )
    .unwrap();

    fixture.set_expiration();
    let order = |sell: Asset, receive: Asset| LimitOrderCreateOperation {
        seller: alice.id,
        amount_to_sell: sell,
        min_to_receive: receive,
        ..LimitOrderCreateOperation::default()
    };

    // The key is not authorized yet.
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(
            &mut fixture,
            vec![Operation::LimitOrderCreate(order(Asset::new(60, acoin1), Asset::new(15, bcoin1)))],
            &some_private_key,
        ),
    );

    // Alice authorizes the key to trade ACOINs for BCOINs in either direction.
    let is_acoin = Restriction::new(
        UnsignedInt(1), // asset::asset_id
        FunctionType::In,
        RestrictionArgument::FlatSetAsset([acoin1].into_iter().collect()),
    );
    let is_bcoin = Restriction::new(
        UnsignedInt(1),
        FunctionType::In,
        RestrictionArgument::FlatSetAsset([bcoin1, bcoin2, bcoin3].into_iter().collect()),
    );
    let branch_sell_acoin_buy_bcoin = vec![
        Restriction::new(
            UnsignedInt(2), // limit_order_create::amount_to_sell
            FunctionType::Attr,
            RestrictionArgument::VectorRestriction(vec![is_acoin.clone()]),
        ),
        Restriction::new(
            UnsignedInt(3), // limit_order_create::min_to_receive
            FunctionType::Attr,
            RestrictionArgument::VectorRestriction(vec![is_bcoin.clone()]),
        ),
    ];
    let branch_sell_bcoin_buy_acoin = vec![
        Restriction::new(
            UnsignedInt(2),
            FunctionType::Attr,
            RestrictionArgument::VectorRestriction(vec![is_bcoin]),
        ),
        Restriction::new(
            UnsignedInt(3),
            FunctionType::Attr,
            RestrictionArgument::VectorRestriction(vec![is_acoin]),
        ),
    ];
    let trade = Restriction::new(
        UnsignedInt(999), // not a member: logical_or ignores it
        FunctionType::LogicalOr,
        RestrictionArgument::VectorVectorRestriction(vec![
            branch_sell_acoin_buy_bcoin,
            branch_sell_bcoin_buy_acoin,
        ]),
    );
    let mut authorize_orders = CustomAuthorityCreateOperation::default();
    authorize_orders.account = alice.id;
    authorize_orders.auth.key_auths.insert(some_public_key, 1);
    authorize_orders.auth.weight_threshold = 1;
    authorize_orders.enabled = true;
    authorize_orders.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize_orders.operation_type = UnsignedInt(1); // limit_order_create
    authorize_orders.restrictions = vec![trade];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize_orders)], &alice_key)
        .unwrap();

    // And to cancel limit orders.
    let mut authorize_cancels = CustomAuthorityCreateOperation::default();
    authorize_cancels.account = alice.id;
    authorize_cancels.auth.key_auths.insert(some_public_key, 1);
    authorize_cancels.auth.weight_threshold = 1;
    authorize_cancels.enabled = true;
    authorize_cancels.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize_cancels.operation_type = UnsignedInt(2); // limit_order_cancel
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize_cancels)], &alice_key)
        .unwrap();

    fixture.generate_block();

    // The key places an order for Alice and cancels it.
    let processed = push_signed(
        &mut fixture,
        vec![Operation::LimitOrderCreate(order(Asset::new(60, acoin1), Asset::new(15, bcoin1)))],
        &some_private_key,
    )
    .unwrap();
    let order_id = match processed.operation_results[0] {
        protocol::core::base::OperationResult::ObjectId(id) => id,
        ref other => panic!("expected an object id, got {other:?}"),
    };
    assert!(fixture.db.find::<LimitOrderObject>(order_id).unwrap().is_some());
    push_signed(
        &mut fixture,
        vec![Operation::LimitOrderCancel(LimitOrderCancelOperation {
            fee_paying_account: alice.id,
            order: LimitOrderId::from_object_id(order_id).unwrap(),
            ..LimitOrderCancelOperation::default()
        })],
        &some_private_key,
    )
    .unwrap();
    fixture.generate_block();

    // Several exchanges are not covered by the authority.
    for (sell, receive) in [
        (Asset::new(60, acoin1), Asset::new(15, ccoin1)),
        (Asset::new(60, ccoin1), Asset::new(15, acoin1)),
        (Asset::new(60, bcoin1), Asset::new(15, ccoin1)),
        (Asset::new(60, ccoin1), Asset::new(15, bcoin1)),
        (Asset::new(60, bcoin1), Asset::new(15, bcoin2)),
    ] {
        let error = push_signed(
            &mut fixture,
            vec![Operation::LimitOrderCreate(order(sell, receive))],
            &some_private_key,
        )
        .expect_err("the exchange is not authorized");
        assert_eq!(
            error.code(),
            protocol::ops::exceptions::ProtocolExceptionKind::TxMissingActiveAuth.code()
        );
    }

    // These are covered.
    for (sell, receive) in [
        (Asset::new(60, acoin1), Asset::new(15, bcoin1)),
        (Asset::new(60, acoin1), Asset::new(15, bcoin2)),
        (Asset::new(60, acoin1), Asset::new(15, bcoin3)),
        (Asset::new(60, bcoin1), Asset::new(15, acoin1)),
    ] {
        bump_expiration(&mut fixture, 5);
        push_signed(
            &mut fixture,
            vec![Operation::LimitOrderCreate(order(sell, receive))],
            &some_private_key,
        )
        .unwrap();
    }
    let _ = IssuerPermissions::CHARGE_MARKET_FEE;
}

/// `custom_authority_tests/feed_publisher_authorizes_other_account`: Bob may
/// publish a feed for feedproducer once authorized, and the authorization
/// follows Bob's account when he changes his active key.
#[test]
fn feed_publisher_authorizes_other_account() {
    use fc_base::safe::Safe;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::AssetPublishFeedOperation;
    use protocol::auth::account::AccountUpdateOperation;
    use protocol::auth::authority::Authority;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{publish_feed, update_feed_producers};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture =
        DatabaseFixture::for_test("feed_publisher_authorizes_other_account", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, feedproducer);
    let bitusd = fixture
        .create_bitasset("USDBIT", feedproducer.id, 100, IssuerPermissions::CHARGE_MARKET_FEE, 2, AssetId::default(), Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    fixture.generate_block();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, AssetId::default()));
    current_feed.core_exchange_rate = current_feed.settlement_price;
    publish_feed(&mut fixture, bitusd, feedproducer.id, &current_feed, None);

    actors!(fixture, bob);
    fixture.fund(bob.id, Asset::new(100 * PRECISION, AssetId::default())).unwrap();
    fixture.generate_block();
    let bob_key = bob.private_key.clone();
    let producer_key = feedproducer.private_key.clone();

    let pop = AssetPublishFeedOperation {
        publisher: feedproducer.id,
        asset_id: bitusd,
        feed: current_feed.clone(),
        ..AssetPublishFeedOperation::default()
    };

    // Bob is not authorized to publish the feed for feedproducer.
    let error = push_signed(&mut fixture, vec![Operation::AssetPublishFeed(pop.clone())], &bob_key)
        .expect_err("Bob is not a feed producer");
    assert_eq!(
        error.code(),
        protocol::ops::exceptions::ProtocolExceptionKind::TxMissingActiveAuth.code()
    );

    // feedproducer authorizes Bob.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = feedproducer.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(19); // asset_publish_feed
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &producer_key)
        .unwrap();
    let auth_id = first_custom_authority_id(&fixture, feedproducer.id, 19);

    // Bob may publish now.
    bump_expiration(&mut fixture, 5);
    push_signed(&mut fixture, vec![Operation::AssetPublishFeed(pop.clone())], &bob_key).unwrap();
    fixture.generate_block();

    // A key not associated with Bob cannot.
    let new_bob_private_key = keys::generate_private_key("new Bob key");
    bump_expiration(&mut fixture, 5);
    assert!(push_signed(
        &mut fixture,
        vec![Operation::AssetPublishFeed(pop.clone())],
        &new_bob_private_key,
    )
    .is_err());
    fixture.generate_block();

    // Bob changes his active key.
    let new_bob_public_key = keys::public_key_of(&new_bob_private_key);
    let mut active = Authority::default();
    active.weight_threshold = 1;
    active.key_auths.insert(new_bob_public_key, 1);
    let uop = AccountUpdateOperation {
        account: bob.id,
        active: Some(active),
        ..AccountUpdateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::AccountUpdate(uop)], &bob_key).unwrap();

    // The authorization follows Bob's account: the new key works.
    push_signed(
        &mut fixture,
        vec![Operation::AssetPublishFeed(pop.clone())],
        &new_bob_private_key,
    )
    .unwrap();

    // feedproducer disables the authorization.
    let mut disable = CustomAuthorityUpdateOperation::default();
    disable.account = feedproducer.id;
    disable.authority_to_update = auth_id;
    disable.new_enabled = Some(false);
    push_signed(&mut fixture, vec![Operation::CustomAuthorityUpdate(disable)], &producer_key)
        .unwrap();
    fixture.generate_block();

    // Bob's new key is no longer authorized.
    bump_expiration(&mut fixture, 5);
    assert!(push_signed(
        &mut fixture,
        vec![Operation::AssetPublishFeed(pop)],
        &new_bob_private_key,
    )
    .is_err());
}

/// `custom_authority_tests/authorized_feed_publisher_other_key_custom_auths`:
/// a bare key authorized by feedproducer may publish feeds on its behalf.
#[test]
fn authorized_feed_publisher_other_key_custom_auths() {
    use fc_base::safe::Safe;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::asset_ops::AssetPublishFeedOperation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::update_feed_producers;

    let mut fixture = DatabaseFixture::for_test(
        "authorized_feed_publisher_other_key_custom_auths",
        "custom_authority_tests",
    );
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, feedproducer);
    let bitusd = fixture
        .create_bitasset("USDBIT", feedproducer.id, 100, IssuerPermissions::CHARGE_MARKET_FEE, 2, AssetId::default(), Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    update_feed_producers(&mut fixture, bitusd, &[feedproducer.id]);
    let mut current_feed = PriceFeed::default();
    current_feed.maintenance_collateral_ratio = 1750;
    current_feed.maximum_short_squeeze_ratio = 1100;
    current_feed.settlement_price = Price::new(Asset::new(1, bitusd), Asset::new(5, AssetId::default()));
    current_feed.core_exchange_rate = current_feed.settlement_price;
    let pop = AssetPublishFeedOperation {
        publisher: feedproducer.id,
        asset_id: bitusd,
        feed: current_feed,
        ..AssetPublishFeedOperation::default()
    };
    fixture.generate_block();

    // A key that can be authorized, though it belongs to no account.
    let some_private_key = keys::generate_private_key("some key");
    let some_public_key = keys::public_key_of(&some_private_key);

    // feedproducer authorizes the key to publish feeds.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = feedproducer.id;
    authorize.auth.key_auths.insert(some_public_key, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(19); // asset_publish_feed
    let producer_key = feedproducer.private_key.clone();
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &producer_key)
        .unwrap();

    // The authorized key publishes the feed.
    push_signed(&mut fixture, vec![Operation::AssetPublishFeed(pop)], &some_private_key).unwrap();
}

/// `custom_authority_tests/authorized_faucet_other_key_custom_auths`: a bare
/// key authorized by a lifetime-member faucet may register accounts.
#[test]
fn authorized_faucet_other_key_custom_auths() {
    use parity_vectors::{actors, keys};
    use protocol::auth::account::AccountCreateOperation;
    use protocol::auth::authority::Authority;
    use protocol::asset::asset::Asset;
    use protocol::types::config::PROXY_TO_SELF_ACCOUNT;
    use protocol::types::ids::AssetId;

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test(
        "authorized_faucet_other_key_custom_auths",
        "custom_authority_tests",
    );
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, faucet, charlie);
    fixture
        .fund(faucet.id, protocol::asset::asset::Asset::new(500_000 * PRECISION, AssetId::default()))
        .unwrap();
    upgrade_to_lifetime_member(&mut fixture, faucet.id);
    let faucet_key = faucet.private_key.clone();

    // `create_account_by_name(name, registrar)`.
    let create_account_by_name = |name: &str| -> AccountCreateOperation {
        let new_key = keys::public_key_of(&keys::generate_private_key(&format!("{name} seed")));
        let mut create = AccountCreateOperation {
            registrar: faucet.id,
            name: name.to_string(),
            ..AccountCreateOperation::default()
        };
        let mut owner = Authority::default();
        owner.weight_threshold = 1;
        owner.key_auths.insert(new_key, 1);
        create.owner = owner.clone();
        create.active = owner;
        create.options.memo_key = new_key;
        create.options.voting_account = PROXY_TO_SELF_ACCOUNT;
        create
    };

    // The faucet registers the first account itself.
    push_signed(
        &mut fixture,
        vec![Operation::AccountCreate(create_account_by_name("account1"))],
        &faucet_key,
    )
    .unwrap();

    // A key that can be authorized, though it belongs to no account.
    let some_private_key = keys::generate_private_key("some key");
    let some_public_key = keys::public_key_of(&some_private_key);

    // The key is not authorized yet.
    assert!(push_signed(
        &mut fixture,
        vec![Operation::AccountCreate(create_account_by_name("account2"))],
        &some_private_key,
    )
    .is_err());

    // The faucet authorizes the key to register accounts.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = faucet.id;
    authorize.auth.key_auths.insert(some_public_key, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(5); // account_create
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &faucet_key)
        .unwrap();
    fixture.generate_block();

    // The key registers account2 and account3.
    for name in ["account2", "account3"] {
        bump_expiration(&mut fixture, 5);
        push_signed(
            &mut fixture,
            vec![Operation::AccountCreate(create_account_by_name(name))],
            &some_private_key,
        )
        .unwrap();
    }

    // The key cannot transfer out of the faucet account.
    let mut top = TransferOperation::default();
    top.from = faucet.id;
    top.to = charlie.id;
    top.amount = Asset::new(99 * PRECISION, AssetId::default());
    top.fee = Asset::new(0, AssetId::new(1).unwrap());
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &some_private_key),
    );

    // It can still register accounts.
    bump_expiration(&mut fixture, 5);
    push_signed(
        &mut fixture,
        vec![Operation::AccountCreate(create_account_by_name("account4"))],
        &some_private_key,
    )
    .unwrap();
}

/// `custom_authority_tests/authorized_asset_issue_exceptions_1`: Bob may issue
/// Alice's ALICECOIN but only from that asset and never to the banned account.
#[test]
fn authorized_asset_issue_exceptions_1() {
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price};
    use protocol::core::operations::AssetIssueOperation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test(
        "authorized_asset_issue_exceptions_1",
        "custom_authority_tests",
    );
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob, allowed1, allowed2, banned1, allowed3);
    fixture
        .fund(alice.id, protocol::asset::asset::Asset::new(500_000 * PRECISION, AssetId::default()))
        .unwrap();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();

    upgrade_to_lifetime_member(&mut fixture, alice.id);
    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let mut uia = |fixture: &mut DatabaseFixture, name: &str| {
        fixture
            .create_user_issued_asset_with(
                name,
                alice.id,
                IssuerPermissions::WHITE_LIST,
                cer,
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap()
    };
    let alicecoin = uia(&mut fixture, "ALICECOIN");
    let specialcoin = uia(&mut fixture, "SPECIALCOIN");
    fixture.generate_block();

    let issue = |amount: Asset, to: AccountId| AssetIssueOperation {
        issuer: alice.id,
        asset_to_issue: amount,
        issue_to_account: to,
        ..AssetIssueOperation::default()
    };

    // Alice issues as the issuer.
    push_signed(
        &mut fixture,
        vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed1.id))],
        &alice_key,
    )
    .unwrap();

    // Bob is not authorized.
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(
            &mut fixture,
            vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed2.id))],
            &bob_key,
        ),
    );

    // Alice authorizes Bob to issue ALICECOIN, except to banned1.
    let authorize = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(14), // asset_issue
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(bob.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(2), // asset_issue::asset_to_issue
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(1), // asset::asset_id
                    FunctionType::Eq,
                    RestrictionArgument::Asset(alicecoin),
                )]),
            ),
            Restriction::new(
                UnsignedInt(3), // asset_issue::issue_to_account
                FunctionType::Ne,
                RestrictionArgument::Account(banned1.id),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // Bob may issue ALICECOIN to allowed2 now.
    push_signed(
        &mut fixture,
        vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed2.id))],
        &bob_key,
    )
    .unwrap();

    // He may not issue SPECIALCOIN: the first restriction rejects.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AssetIssue(issue(Asset::new(100, specialcoin), allowed3.id))],
            &bob_key,
        ),
    );

    // He may not issue ALICECOIN to banned1: the second restriction rejects.
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), banned1.id))],
            &bob_key,
        ),
    );
}

/// `custom_authority_tests/authorized_asset_issue_exceptions_2`: Bob may issue
/// Alice's ALICECOIN but never to the three banned accounts.
#[test]
fn authorized_asset_issue_exceptions_2() {
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price};
    use protocol::core::operations::AssetIssueOperation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test(
        "authorized_asset_issue_exceptions_2",
        "custom_authority_tests",
    );
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob, allowed1, allowed2, banned1, banned2, banned3, allowed3);
    fixture
        .fund(alice.id, protocol::asset::asset::Asset::new(500_000 * PRECISION, AssetId::default()))
        .unwrap();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();

    upgrade_to_lifetime_member(&mut fixture, alice.id);
    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let mut uia = |fixture: &mut DatabaseFixture, name: &str| {
        fixture
            .create_user_issued_asset_with(
                name,
                alice.id,
                IssuerPermissions::WHITE_LIST,
                cer,
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap()
    };
    let alicecoin = uia(&mut fixture, "ALICECOIN");
    let specialcoin = uia(&mut fixture, "SPECIALCOIN");
    fixture.generate_block();

    let issue = |amount: Asset, to: AccountId| AssetIssueOperation {
        issuer: alice.id,
        asset_to_issue: amount,
        issue_to_account: to,
        ..AssetIssueOperation::default()
    };

    // Alice issues as the issuer.
    push_signed(
        &mut fixture,
        vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed1.id))],
        &alice_key,
    )
    .unwrap();

    // Bob is not authorized.
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(
            &mut fixture,
            vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed2.id))],
            &bob_key,
        ),
    );

    // Alice authorizes Bob to issue ALICECOIN, except to banned1, banned2 and
    // banned3.
    let authorize = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(14), // asset_issue
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(bob.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(2), // asset_issue::asset_to_issue
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(1), // asset::asset_id
                    FunctionType::Eq,
                    RestrictionArgument::Asset(alicecoin),
                )]),
            ),
            Restriction::new(
                UnsignedInt(3), // asset_issue::issue_to_account
                FunctionType::NotIn,
                RestrictionArgument::FlatSetAccount(
                    [banned1.id, banned2.id, banned3.id].into_iter().collect(),
                ),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // Bob may issue ALICECOIN to allowed2 now.
    push_signed(
        &mut fixture,
        vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed2.id))],
        &bob_key,
    )
    .unwrap();

    // He may not issue SPECIALCOIN: the first restriction rejects.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AssetIssue(issue(Asset::new(100, specialcoin), allowed3.id))],
            &bob_key,
        ),
    );

    // He may not issue ALICECOIN to any banned account: the second
    // restriction rejects.
    for banned in [banned1.id, banned2.id, banned3.id] {
        expect_exception_string(
            "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
            push_signed(
                &mut fixture,
                vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), banned))],
                &bob_key,
            ),
        );
    }

    // He may issue ALICECOIN to any other account.
    push_signed(
        &mut fixture,
        vec![Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed3.id))],
        &bob_key,
    )
    .unwrap();
}

/// `custom_authority_tests/authorized_override_transfer`: Bob may override
/// transfers of Alice's ALICECOIN from the suspicious accounts only, and the
/// balances move exactly as authorized.
#[test]
fn authorized_override_transfer() {
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price};
    use protocol::core::operations::AssetIssueOperation;
    use protocol::ops::transfer::OverrideTransferOperation;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::DEFAULT_UIA_ASSET_ISSUER_PERMISSION;

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_override_transfer", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob, allowed1, allowed2, suspicious1, suspicious2, allowed3, arbitrator);
    fixture
        .fund(alice.id, protocol::asset::asset::Asset::new(500_000 * PRECISION, AssetId::default()))
        .unwrap();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();

    upgrade_to_lifetime_member(&mut fixture, alice.id);
    let cer = Price::new(
        Asset::new(1, AssetId::new(1).unwrap()),
        Asset::new(1, AssetId::default()),
    );
    let mut uia = |fixture: &mut DatabaseFixture, name: &str| {
        fixture
            .create_user_issued_asset_with(
                name,
                alice.id,
                DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
                cer,
                2,
                0,
                parity_vectors::database_fixture::AdditionalAssetOptions::default(),
            )
            .unwrap()
    };
    let alicecoin = uia(&mut fixture, "ALICECOIN");
    let specialcoin = uia(&mut fixture, "SPECIALCOIN");
    fixture.generate_block();

    let issue = |amount: Asset, to: AccountId| AssetIssueOperation {
        issuer: alice.id,
        asset_to_issue: amount,
        issue_to_account: to,
        ..AssetIssueOperation::default()
    };
    let override_op = |amount: Asset, from: AccountId| OverrideTransferOperation {
        issuer: alice.id,
        from,
        to: arbitrator.id,
        amount,
        ..OverrideTransferOperation::default()
    };

    // Fund the accounts.
    push_signed(
        &mut fixture,
        vec![
            Operation::AssetIssue(issue(Asset::new(100, alicecoin), allowed1.id)),
            Operation::AssetIssue(issue(Asset::new(200, alicecoin), allowed2.id)),
            Operation::AssetIssue(issue(Asset::new(300, alicecoin), allowed3.id)),
            Operation::AssetIssue(issue(Asset::new(100, alicecoin), suspicious1.id)),
            Operation::AssetIssue(issue(Asset::new(200, alicecoin), suspicious2.id)),
            Operation::AssetIssue(issue(Asset::new(1000, specialcoin), allowed1.id)),
            Operation::AssetIssue(issue(Asset::new(2000, specialcoin), allowed2.id)),
            Operation::AssetIssue(issue(Asset::new(3000, specialcoin), allowed3.id)),
            Operation::AssetIssue(issue(Asset::new(1000, specialcoin), suspicious1.id)),
            Operation::AssetIssue(issue(Asset::new(2000, specialcoin), suspicious2.id)),
        ],
        &alice_key,
    )
    .unwrap();

    // Alice overrides some transfers herself.
    for (amount, from) in [
        (Asset::new(20, alicecoin), allowed1.id),
        (Asset::new(20, alicecoin), suspicious1.id),
        (Asset::new(200, specialcoin), allowed1.id),
        (Asset::new(200, specialcoin), suspicious1.id),
    ] {
        push_signed(&mut fixture, vec![Operation::OverrideTransfer(override_op(amount, from))], &alice_key)
            .unwrap();
    }
    assert_eq!(fixture.get_balance(allowed1.id, alicecoin), 80);
    assert_eq!(fixture.get_balance(suspicious1.id, alicecoin), 80);
    assert_eq!(fixture.get_balance(allowed1.id, specialcoin), 800);
    assert_eq!(fixture.get_balance(suspicious1.id, specialcoin), 800);

    // Bob is not authorized yet.
    for amount in [Asset::new(25, alicecoin), Asset::new(25, specialcoin)] {
        expect_exception_string(
            "\"rejected_custom_auths\":[]",
            push_signed(&mut fixture, vec![Operation::OverrideTransfer(override_op(amount, allowed1.id))], &bob_key),
        );
    }

    // Alice authorizes Bob to override ALICECOIN transfers from the
    // suspicious accounts.
    let authorize = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(38), // override_transfer
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(bob.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(4), // override_transfer::amount
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(1), // asset::asset_id
                    FunctionType::Eq,
                    RestrictionArgument::Asset(alicecoin),
                )]),
            ),
            Restriction::new(
                UnsignedInt(2), // override_transfer::from
                FunctionType::In,
                RestrictionArgument::FlatSetAccount(
                    [suspicious1.id, suspicious2.id].into_iter().collect(),
                ),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // Bob overrides 25 ALICECOIN from suspicious1.
    push_signed(
        &mut fixture,
        vec![Operation::OverrideTransfer(override_op(Asset::new(25, alicecoin), suspicious1.id))],
        &bob_key,
    )
    .unwrap();
    assert_eq!(fixture.get_balance(suspicious1.id, alicecoin), 80 - 25);

    // He may not override SPECIALCOIN.
    for from in [suspicious1.id, allowed3.id] {
        expect_exception_string(
            "\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]",
            push_signed(
                &mut fixture,
                vec![Operation::OverrideTransfer(override_op(Asset::new(250, specialcoin), from))],
                &bob_key,
            ),
        );
    }

    // He may not override ALICECOIN from allowed2.
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::OverrideTransfer(override_op(Asset::new(20, alicecoin), allowed2.id))],
            &bob_key,
        ),
    );
    assert_eq!(fixture.get_balance(allowed2.id, alicecoin), 200);
    assert_eq!(fixture.get_balance(allowed2.id, specialcoin), 2000);

    // Alice overrides 500 SPECIALCOIN from allowed3.
    push_signed(
        &mut fixture,
        vec![Operation::OverrideTransfer(override_op(Asset::new(500, specialcoin), allowed3.id))],
        &alice_key,
    )
    .unwrap();
    assert_eq!(fixture.get_balance(allowed3.id, alicecoin), 300);
    assert_eq!(fixture.get_balance(allowed3.id, specialcoin), 3000 - 500);
}

/// `custom_authority_tests/authorized_cold_wallet_key_custom_auths`: a key
/// authorized to transfer only USDBIT from the cold wallet to the hot wallet.
#[test]
fn authorized_cold_wallet_key_custom_auths() {
    use fc_base::safe::Safe;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_cold_wallet_key_custom_auths", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, feedproducer, coldwallet, hotwallet, hacker);
    let core = AssetId::default();
    let usd = fixture
        .create_bitasset("USDBIT", feedproducer.id, 100, IssuerPermissions::CHARGE_MARKET_FEE, 2, core, Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    let mut feed = PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    feed.settlement_price = Price::new(Asset::new(1, usd), Asset::new(5, core));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut fixture, usd, feedproducer.id, &feed, None);

    let init_balance: i64 = 100 * PRECISION;
    fixture.fund(coldwallet.id, Asset::new(init_balance, core)).unwrap();
    borrow(&mut fixture, coldwallet.id, Asset::new(1000, usd), Asset::new(15_000, core));

    assert_eq!(fixture.get_balance(coldwallet.id, usd), 1000);
    assert_eq!(fixture.get_balance(coldwallet.id, core), init_balance - 15_000);

    let some_private_key = keys::generate_private_key("some key");
    let some_public_key = keys::public_key_of(&some_private_key);

    // coldwallet authorizes the key to transfer USDBIT to hotwallet.
    let authorize = CustomAuthorityCreateOperation {
        account: coldwallet.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(0), // transfer
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.key_auths.insert(some_public_key, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(2), // transfer::to
                FunctionType::Eq,
                RestrictionArgument::Account(hotwallet.id),
            ),
            Restriction::new(
                UnsignedInt(3), // transfer::amount
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(1), // asset::asset_id
                    FunctionType::Eq,
                    RestrictionArgument::Asset(usd),
                )]),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    assert_eq!(Restriction::restriction_count_of(&authorize.restrictions), 3);
    let cold_key = coldwallet.private_key.clone();
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &cold_key).unwrap();

    let transfer = |to: AccountId, amount: Asset| TransferOperation {
        from: coldwallet.id,
        to,
        amount,
        fee: Asset::new(0, core),
        ..TransferOperation::default()
    };

    // To the hacker: the destination restriction rejects.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(transfer(hacker.id, Asset::new(99, usd)))], &some_private_key),
    );

    // To the hot wallet but in CORE: the asset restriction rejects.
    expect_exception_string(
        "\"rejection_path\":[[0,1],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(transfer(hotwallet.id, Asset::new(99, core)))], &some_private_key),
    );

    // To the hot wallet in USDBIT: accepted.
    push_signed(&mut fixture, vec![Operation::Transfer(transfer(hotwallet.id, Asset::new(99, usd)))], &some_private_key)
        .unwrap();
    assert_eq!(fixture.get_balance(hotwallet.id, usd), 99);
}

/// `custom_authority_tests/authorized_transfer_with_memo_1`: Alice's authority
/// for Bob allows a transfer to Charlie when the memo is unset or carries Bob's
/// key as sender and Diana's as recipient.
#[test]
fn authorized_transfer_with_memo_1() {
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::Asset;
    use protocol::ops::memo::MemoData;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("authorized_transfer_with_memo_1", "custom_authority_tests");
    actors!(fixture, alice, bob, charlie, diana);
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1000, AssetId::default()))
        .unwrap();
    assert_eq!(fixture.get_balance(alice.id, AssetId::default()), 1000);
    for who in [bob.id, charlie.id, diana.id] {
        assert_eq!(fixture.get_balance(who, AssetId::default()), 0);
    }
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let charlie_key = charlie.private_key.clone();
    let diana_key = diana.private_key.clone();
    let alice_public = keys::public_key_of(&alice_key);
    let bob_public = keys::public_key_of(&bob_key);
    let charlie_public = keys::public_key_of(&charlie_key);
    let diana_public = keys::public_key_of(&diana_key);

    // Alice transfers 50 to Charlie with a memo for Bob.
    let message = "Dear Bob,\n\nMoney!\n\nLove, Alice";
    let mut memo = MemoData::default();
    memo.set_message(&alice_key, &bob_public, message, 0);
    let mut top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &alice_key).unwrap();
    assert_eq!(fixture.get_balance(alice.id, AssetId::default()), 950);
    assert_eq!(fixture.get_balance(bob.id, AssetId::default()), 0);
    assert_eq!(fixture.get_balance(charlie.id, AssetId::default()), 50);
    assert_eq!(fixture.get_balance(diana.id, AssetId::default()), 0);
    let stored = fixture.db.get_recent_transaction(&fixture.trx.id().unwrap()).unwrap();
    let stored_memo = match &stored.transaction.operations[0] {
        Operation::Transfer(op) => op.memo.clone().unwrap(),
        other => panic!("expected a transfer, got {other:?}"),
    };
    assert_eq!(stored_memo.get_message(&bob_key, &alice_public).unwrap(), message);
    fixture.generate_block();

    // Bob is not authorized to transfer from Alice yet.
    top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        ..TransferOperation::default()
    };
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key),
    );

    // Alice authorizes Bob to transfer to Charlie when the memo is unset or
    // from Bob to Diana.
    let authorize = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(0),
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(bob.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(2), // transfer::to
                FunctionType::Eq,
                RestrictionArgument::Account(charlie.id),
            ),
            Restriction::new(
                UnsignedInt(999),
                FunctionType::LogicalOr,
                RestrictionArgument::VectorVectorRestriction(vec![
                    vec![Restriction::new(
                        UnsignedInt(4), // transfer::memo
                        FunctionType::Eq,
                        RestrictionArgument::Void(protocol::auth::compat::VoidT),
                    )],
                    vec![Restriction::new(
                        UnsignedInt(4),
                        FunctionType::Attr,
                        RestrictionArgument::VectorRestriction(vec![
                            Restriction::new(
                                UnsignedInt(1), // memo_data::to
                                FunctionType::Eq,
                                RestrictionArgument::PublicKey(diana_public),
                            ),
                            Restriction::new(
                                UnsignedInt(0), // memo_data::from
                                FunctionType::Eq,
                                RestrictionArgument::PublicKey(bob_public),
                            ),
                        ]),
                    )],
                ]),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // The transfer without a memo is allowed.
    push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key).unwrap();
    assert_eq!(fixture.get_balance(alice.id, AssetId::default()), 900);
    assert_eq!(fixture.get_balance(bob.id, AssetId::default()), 0);
    assert_eq!(fixture.get_balance(charlie.id, AssetId::default()), 100);
    assert_eq!(fixture.get_balance(diana.id, AssetId::default()), 0);
    fixture.generate_block();

    // With a memo from Bob to Diana it is allowed too.
    let message = "Dear Diana,\n\nOnly you should be able to read this\n\nLove, Bob";
    let mut memo = MemoData::default();
    memo.set_message(&bob_key, &diana_public, message, 0);
    top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key).unwrap();
    assert_eq!(fixture.get_balance(alice.id, AssetId::default()), 850);
    assert_eq!(fixture.get_balance(charlie.id, AssetId::default()), 150);
    let stored = fixture.db.get_recent_transaction(&fixture.trx.id().unwrap()).unwrap();
    let stored_memo = match &stored.transaction.operations[0] {
        Operation::Transfer(op) => op.memo.clone().unwrap(),
        other => panic!("expected a transfer, got {other:?}"),
    };
    assert_eq!(stored_memo.get_message(&diana_key, &bob_public).unwrap(), message);
    fixture.generate_block();

    // A memo from Bob to Charlie rejects: both logical-OR branches fail.
    let mut memo = MemoData::default();
    memo.set_message(&bob_key, &charlie_public, "Dear Charlie,\n\nOnly you should be able to read this\n\nLove, Bob", 0);
    top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    expect_exception_string(
        "[[0,1],[1,[{\"success\":false,\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]},{\"success\":false,\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]}]]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &bob_key),
    );
    fixture.generate_block();

    // A transfer to Diana rejects on the destination restriction.
    top = TransferOperation {
        from: alice.id,
        to: diana.id,
        amount: Asset::new(50, AssetId::default()),
        ..TransferOperation::default()
    };
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &bob_key),
    );
}

/// `custom_authority_tests/authorized_transfer_with_memo_2`: like `_1` but the
/// memo is required to be from Bob to Diana, so a missing memo rejects with
/// `null_optional`.
#[test]
fn authorized_transfer_with_memo_2() {
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::Asset;
    use protocol::ops::memo::MemoData;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("authorized_transfer_with_memo_2", "custom_authority_tests");
    actors!(fixture, alice, bob, charlie, diana);
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1000, AssetId::default()))
        .unwrap();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let charlie_key = charlie.private_key.clone();
    let diana_key = diana.private_key.clone();
    let alice_public = keys::public_key_of(&alice_key);
    let bob_public = keys::public_key_of(&bob_key);
    let charlie_public = keys::public_key_of(&charlie_key);
    let diana_public = keys::public_key_of(&diana_key);

    // Alice transfers 50 to Charlie with a memo for Bob.
    let message = "Dear Bob,\n\nMoney!\n\nLove, Alice";
    let mut memo = MemoData::default();
    memo.set_message(&alice_key, &bob_public, message, 0);
    let mut top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &alice_key).unwrap();
    let stored = fixture.db.get_recent_transaction(&fixture.trx.id().unwrap()).unwrap();
    let stored_memo = match &stored.transaction.operations[0] {
        Operation::Transfer(op) => op.memo.clone().unwrap(),
        other => panic!("expected a transfer, got {other:?}"),
    };
    assert_eq!(stored_memo.get_message(&bob_key, &alice_public).unwrap(), message);
    fixture.generate_block();

    // Bob is not authorized to transfer from Alice yet.
    top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        ..TransferOperation::default()
    };
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key),
    );

    // Alice authorizes Bob to transfer to Charlie with a memo from Bob to
    // Diana.
    let authorize = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 1000,
        ),
        operation_type: UnsignedInt(0),
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(bob.id, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(2), // transfer::to
                FunctionType::Eq,
                RestrictionArgument::Account(charlie.id),
            ),
            Restriction::new(
                UnsignedInt(4), // transfer::memo
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![
                    Restriction::new(
                        UnsignedInt(1), // memo_data::to
                        FunctionType::Eq,
                        RestrictionArgument::PublicKey(diana_public),
                    ),
                    Restriction::new(
                        UnsignedInt(0), // memo_data::from
                        FunctionType::Eq,
                        RestrictionArgument::PublicKey(bob_public),
                    ),
                ]),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // A transfer without a memo rejects with null_optional.
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"null_optional\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &bob_key),
    );
    fixture.generate_block();

    // With a memo from Bob to Diana it is allowed.
    let message = "Dear Diana,\n\nOnly you should be able to read this\n\nLove, Bob";
    let mut memo = MemoData::default();
    memo.set_message(&bob_key, &diana_public, message, 0);
    top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::Transfer(top.clone())], &bob_key).unwrap();
    assert_eq!(fixture.get_balance(alice.id, AssetId::default()), 900);
    assert_eq!(fixture.get_balance(charlie.id, AssetId::default()), 100);
    let stored = fixture.db.get_recent_transaction(&fixture.trx.id().unwrap()).unwrap();
    let stored_memo = match &stored.transaction.operations[0] {
        Operation::Transfer(op) => op.memo.clone().unwrap(),
        other => panic!("expected a transfer, got {other:?}"),
    };
    assert_eq!(stored_memo.get_message(&diana_key, &bob_public).unwrap(), message);
    fixture.generate_block();

    // A memo from Bob to Charlie rejects on the inner restriction.
    let mut memo = MemoData::default();
    memo.set_message(&bob_key, &charlie_public, "Dear Charlie,\n\nOnly you should be able to read this\n\nLove, Bob", 0);
    top = TransferOperation {
        from: alice.id,
        to: charlie.id,
        amount: Asset::new(50, AssetId::default()),
        memo: Some(memo),
        ..TransferOperation::default()
    };
    expect_exception_string(
        "\"rejection_path\":[[0,1],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &bob_key),
    );
    fixture.generate_block();

    // A transfer to Diana rejects on the destination restriction.
    top = TransferOperation {
        from: alice.id,
        to: diana.id,
        amount: Asset::new(50, AssetId::default()),
        ..TransferOperation::default()
    };
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::Transfer(top)], &bob_key),
    );
}

/// The setup shared by the feed-producer authority tests: a bitasset owned by
/// Alice, funded and upgraded, with the custom authorities enabled.
fn feed_producer_fixture(
    name: &str,
) -> (DatabaseFixture, AssetId, AccountId, platform_crypto::ecc::PrivateKey, AccountId, platform_crypto::ecc::PrivateKey) {
    use parity_vectors::actors;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test(name, "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob);
    fixture
        .fund(alice.id, protocol::asset::asset::Asset::new(500_000 * 100_000, AssetId::default()))
        .unwrap();
    crate::helpers::upgrade_to_lifetime_member(&mut fixture, alice.id);
    let coin = fixture
        .create_bitasset("ALICECOIN", alice.id, 100, 1, 2, AssetId::default(), fc_base::safe::Safe::new(protocol::types::config::MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    fixture.generate_block();
    (
        fixture,
        coin,
        alice.id,
        alice.private_key.clone(),
        bob.id,
        bob.private_key.clone(),
    )
}

/// Build an `asset_update_feed_producers` operation.
fn producers_op(
    issuer: AccountId,
    asset: AssetId,
    producers: &[AccountId],
) -> protocol::asset::asset_ops::AssetUpdateFeedProducersOperation {
    protocol::asset::asset_ops::AssetUpdateFeedProducersOperation {
        issuer,
        asset_to_update: asset,
        new_feed_producers: producers.iter().copied().collect(),
        ..protocol::asset::asset_ops::AssetUpdateFeedProducersOperation::default()
    }
}

/// The custom authority on `account` authorizing `who` for the feed producer
/// update, restricted on member 3 by `function` over `producers`.
fn authorize_feed_producers(
    account: AccountId,
    who: AccountId,
    function: FunctionType,
    producers: &[AccountId],
) -> CustomAuthorityCreateOperation {
    CustomAuthorityCreateOperation {
        account,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(0),
        operation_type: UnsignedInt(13), // asset_update_feed_producers
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.account_auths.insert(who, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![Restriction::new(
            UnsignedInt(3), // new_feed_producers
            function,
            RestrictionArgument::FlatSetAccount(producers.iter().copied().collect()),
        )],
        ..CustomAuthorityCreateOperation::default()
    }
}

/// `custom_authority_tests/authorized_feed_producers_1`: Bob may update the
/// feed producers as long as none of them is untrusted.
#[test]
fn authorized_feed_producers_1() {
    use parity_vectors::actors;

    let (mut fixture, coin, alice, alice_key, bob, bob_key) =
        feed_producer_fixture("authorized_feed_producers_1");
    actors!(fixture, trusted1, trusted2, trusted3, trusted4, trusted5, trusted6);
    let _ = (trusted5, trusted6);
    actors!(fixture, untrusted1, untrusted2, untrusted3);

    // Alice updates the producers herself.
    push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(producers_op(alice, coin, &[trusted1.id, trusted2.id]))], &alice_key).unwrap();
    fixture.generate_block();

    // Bob is not authorized yet.
    let op = producers_op(alice, coin, &[trusted3.id]);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(op.clone())], &bob_key),
    );

    // Alice authorizes Bob, forbidding the untrusted producers.
    let mut authorize = authorize_feed_producers(alice, bob, FunctionType::HasNone, &[untrusted1.id, untrusted2.id, untrusted3.id]);
    authorize.valid_to = chain_core::helpers::TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key).unwrap();
    fixture.generate_block();

    // A trusted-only update passes.
    push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(op)], &bob_key).unwrap();

    // Any untrusted producer rejects.
    for producers in [
        vec![trusted4.id, untrusted1.id],
        vec![untrusted2.id, untrusted3.id],
    ] {
        expect_exception_string(
            "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
            push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(producers_op(alice, coin, &producers))], &bob_key),
        );
    }
}

/// `custom_authority_tests/authorized_feed_producers_2`: Bob may update the
/// feed producers only if all trusted producers stay in the list.
#[test]
fn authorized_feed_producers_2() {
    use parity_vectors::actors;

    let (mut fixture, coin, alice, alice_key, bob, bob_key) =
        feed_producer_fixture("authorized_feed_producers_2");
    actors!(fixture, trusted1, trusted2, trusted3);
    actors!(fixture, unknown1, unknown2, unknown3);

    push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(producers_op(alice, coin, &[trusted1.id, trusted2.id, trusted3.id]))], &alice_key).unwrap();
    fixture.generate_block();

    // Bob is not authorized yet.
    let op = producers_op(alice, coin, &[trusted1.id, trusted2.id, trusted3.id, unknown1.id]);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(op.clone())], &bob_key),
    );

    // Alice authorizes Bob, requiring the trusted producers to stay.
    let mut authorize = authorize_feed_producers(alice, bob, FunctionType::HasAll, &[trusted1.id, trusted2.id, trusted3.id]);
    authorize.valid_to = chain_core::helpers::TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1000);
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key).unwrap();
    fixture.generate_block();

    // Keeping the trusted set (and adding another) passes.
    push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(op)], &bob_key).unwrap();

    // Dropping any trusted producer rejects.
    for producers in [
        vec![unknown2.id, unknown3.id],
        vec![trusted1.id, unknown2.id, unknown3.id],
        vec![trusted1.id, unknown2.id, unknown3.id, trusted2.id],
    ] {
        expect_exception_string(
            "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
            push_signed(&mut fixture, vec![Operation::AssetUpdateFeedProducers(producers_op(alice, coin, &producers))], &bob_key),
        );
    }
}

/// `custom_authority_tests/authorized_htlc_creation`: Bob may create HTLCs for
/// Alice to the gateway once the preimage is at least 512 bytes.
#[test]
fn authorized_htlc_creation() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;

    use crate::htlc_tests::{create_htlc, ripemd160_hash, set_htlc_committee_parameters};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_htlc_creation", "custom_authority_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_40_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_blocks(5);
    fixture.set_expiration();
    fixture.trx_clear();
    set_htlc_committee_parameters(&mut fixture);
    fixture.generate_blocks(5);
    fixture.trx_clear();
    set_custom_authority_options(&mut fixture);
    fixture.set_expiration();

    actors!(fixture, alice, bob, gateway);
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let init_balance: i64 = 100 * PRECISION;
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(init_balance, AssetId::default()))
        .unwrap();

    // Deterministic stand-ins for the C++ random preimages.
    let pre_image = |size: usize| -> Vec<u8> { (0..size).map(|i| (i % 251) as u8).collect() };
    let pre_image_256 = pre_image(256);
    let pre_image_512 = pre_image(512);
    let pre_image_600 = pre_image(600);

    let htlc = |fixture: &DatabaseFixture, preimage: &[u8]| {
        create_htlc(
            fixture,
            alice.id,
            gateway.id,
            Asset::new(PRECISION, AssetId::default()),
            ripemd160_hash(preimage),
            preimage.len() as u16,
            3,
            None,
        )
    };

    // Alice creates one herself.
    let op = htlc(&fixture, &pre_image_256);
    push_signed(&mut fixture, vec![Operation::HtlcCreate(op)], &alice_key).unwrap();
    fixture.generate_block();

    // Bob is not authorized.
    bump_expiration(&mut fixture, 5);
    let op = htlc(&fixture, &pre_image_256);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::HtlcCreate(op)], &bob_key),
    );

    // Alice authorizes Bob for HTLC creations to the gateway with a preimage
    // of at least 512 bytes.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(49); // htlc_create
    authorize.restrictions = vec![
        Restriction::new(
            UnsignedInt(2), // htlc_create::to
            FunctionType::Eq,
            RestrictionArgument::Account(gateway.id),
        ),
        Restriction::new(
            UnsignedInt(5), // htlc_create::preimage_size
            FunctionType::Ge,
            RestrictionArgument::Int64(512),
        ),
    ];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // A 256-byte preimage is too short.
    bump_expiration(&mut fixture, 5);
    let op = htlc(&fixture, &pre_image_256);
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::HtlcCreate(op)], &bob_key),
    );

    // 512 and 600 bytes are accepted.
    for preimage in [&pre_image_512, &pre_image_600] {
        bump_expiration(&mut fixture, 5);
        let op = htlc(&fixture, preimage);
        push_signed(&mut fixture, vec![Operation::HtlcCreate(op)], &bob_key).unwrap();
    }
}

/// `custom_authority_tests/authorized_htlc_redeem`: Bob may redeem the
/// gateway's HTLC once the preimage size restriction matches.
#[test]
fn authorized_htlc_redeem() {
    use chain_core::htlc::HtlcIndex;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::common::CharVector;
    use protocol::ops::htlc::HtlcRedeemOperation;
    use protocol::types::ids::HtlcId;
    use protocol::types::object_id::ObjectIdType;

    use crate::htlc_tests::{create_htlc, ripemd160_hash, set_htlc_committee_parameters};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_htlc_redeem", "custom_authority_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_40_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_blocks(5);
    fixture.set_expiration();
    fixture.trx_clear();
    set_htlc_committee_parameters(&mut fixture);
    fixture.generate_blocks(5);
    fixture.trx_clear();
    set_custom_authority_options(&mut fixture);
    fixture.set_expiration();

    actors!(fixture, alice, bob, gateway);
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let gateway_key = gateway.private_key.clone();
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1000 * PRECISION, AssetId::default()))
        .unwrap();
    fixture
        .transfer(AccountId::default(), gateway.id, Asset::new(50 * PRECISION, AssetId::default()))
        .unwrap();

    let pre_image: Vec<u8> = (0..256).map(|i| (i % 251) as u8).collect();
    let htlc_amount = 25 * PRECISION;

    // Alice creates the HTLC to the gateway.
    let op = create_htlc(
        &fixture,
        alice.id,
        gateway.id,
        Asset::new(htlc_amount, AssetId::default()),
        ripemd160_hash(&pre_image),
        pre_image.len() as u16,
        86_400,
        None,
    );
    push_signed(&mut fixture, vec![Operation::HtlcCreate(op)], &alice_key).unwrap();
    fixture.generate_block();

    // The HTLC id, from the by_from_id index.
    let htlc_id = {
        let index = fixture.db.get_index_type::<HtlcIndex>().unwrap();
        let (_, id) = index
            .indices()
            .by_from_id
            .range((alice.id, ObjectIdType::default())..)
            .take_while(|((account, _), _)| *account == alice.id)
            .next()
            .expect("Alice has an HTLC");
        HtlcId::from_object_id(*id).unwrap()
    };

    let redeem_op = |fixture: &DatabaseFixture| {
        let mut redeem = HtlcRedeemOperation {
            redeemer: gateway.id,
            htlc_id,
            preimage: CharVector::from_bytes(pre_image.clone()),
            ..HtlcRedeemOperation::default()
        };
        redeem.fee = fixture
            .db
            .current_fee_schedule()
            .calculate_fee_operation(&Operation::HtlcRedeem(redeem.clone()))
            .unwrap();
        redeem
    };

    // Bob is not authorized to redeem for the gateway.
    let redeem = redeem_op(&fixture);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::HtlcRedeem(redeem)], &bob_key),
    );

    // The gateway authorizes Bob to redeem a 200-byte preimage.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = gateway.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(50); // htlc_redeem
    authorize.restrictions = vec![Restriction::new(
        UnsignedInt(3), // htlc_redeem::preimage
        FunctionType::Eq,
        RestrictionArgument::Int64(200),
    )];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &gateway_key)
        .unwrap();
    fixture.generate_block();
    let caa_id = first_custom_authority_id(&fixture, gateway.id, 50);

    // The preimage is 256 bytes, not 200: rejected.
    let redeem = redeem_op(&fixture);
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::HtlcRedeem(redeem)], &bob_key),
    );
    fixture.generate_block();

    // Update the restriction to the actual preimage size.
    let update = CustomAuthorityUpdateOperation {
        account: gateway.id,
        authority_to_update: caa_id,
        restrictions_to_remove: [0].into_iter().collect(),
        restrictions_to_add: vec![Restriction::new(
            UnsignedInt(3),
            FunctionType::Eq,
            RestrictionArgument::Int64(pre_image.len() as i64),
        )],
        ..CustomAuthorityUpdateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityUpdate(update)], &gateway_key)
        .unwrap();

    // Bob redeems it now.
    let redeem = redeem_op(&fixture);
    push_signed(&mut fixture, vec![Operation::HtlcRedeem(redeem)], &bob_key).unwrap();
}

/// `custom_authority_tests/authorized_htlc_extension`: Bob may extend Alice's
/// HTLC by more than an hour and at most a day.
#[test]
fn authorized_htlc_extension() {
    use chain_core::htlc::HtlcIndex;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::htlc::HtlcExtendOperation;
    use protocol::types::ids::HtlcId;
    use protocol::types::object_id::ObjectIdType;

    use crate::htlc_tests::{create_htlc, ripemd160_hash, set_htlc_committee_parameters};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_htlc_extension", "custom_authority_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_40_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_blocks(5);
    fixture.set_expiration();
    fixture.trx_clear();
    set_htlc_committee_parameters(&mut fixture);
    fixture.generate_blocks(5);
    fixture.trx_clear();
    set_custom_authority_options(&mut fixture);
    fixture.set_expiration();

    actors!(fixture, alice, bob, gateway);
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    fixture
        .transfer(AccountId::default(), alice.id, Asset::new(1000 * PRECISION, AssetId::default()))
        .unwrap();
    fixture
        .transfer(AccountId::default(), gateway.id, Asset::new(50 * PRECISION, AssetId::default()))
        .unwrap();

    let pre_image: Vec<u8> = (0..256).map(|i| (i % 251) as u8).collect();
    let op = create_htlc(
        &fixture,
        alice.id,
        gateway.id,
        Asset::new(25 * PRECISION, AssetId::default()),
        ripemd160_hash(&pre_image),
        pre_image.len() as u16,
        86_400,
        None,
    );
    push_signed(&mut fixture, vec![Operation::HtlcCreate(op)], &alice_key).unwrap();
    fixture.generate_block();

    let htlc_id = {
        let index = fixture.db.get_index_type::<HtlcIndex>().unwrap();
        let (_, id) = index
            .indices()
            .by_from_id
            .range((alice.id, ObjectIdType::default())..)
            .take_while(|((account, _), _)| *account == alice.id)
            .next()
            .expect("Alice has an HTLC");
        HtlcId::from_object_id(*id).unwrap()
    };

    let extend_op = |fixture: &DatabaseFixture, seconds: u32| {
        let mut extend = HtlcExtendOperation {
            update_issuer: alice.id,
            htlc_id,
            seconds_to_add: seconds,
            ..HtlcExtendOperation::default()
        };
        extend.fee = fixture
            .db
            .current_fee_schedule()
            .calculate_fee_operation(&Operation::HtlcExtend(extend.clone()))
            .unwrap();
        extend
    };

    // Bob is not authorized to extend for Alice.
    let extend = extend_op(&fixture, 24 * 3600);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::HtlcExtend(extend)], &bob_key),
    );

    // Alice authorizes Bob to extend by more than an hour and at most a day.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(52); // htlc_extend
    authorize.restrictions = vec![
        Restriction::new(UnsignedInt(3), FunctionType::Gt, RestrictionArgument::Int64(3600)),
        Restriction::new(UnsignedInt(3), FunctionType::Le, RestrictionArgument::Int64(24 * 3600)),
    ];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // A day and ten hours are inside the range.
    for seconds in [24 * 3600, 10 * 3600] {
        let extend = extend_op(&fixture, seconds);
        push_signed(&mut fixture, vec![Operation::HtlcExtend(extend)], &bob_key).unwrap();
    }

    // Exactly one hour violates the strict lower bound.
    let extend = extend_op(&fixture, 3600);
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::HtlcExtend(extend)], &bob_key),
    );

    // One second over a day violates the upper bound.
    let extend = extend_op(&fixture, 24 * 3600 + 1);
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::HtlcExtend(extend)], &bob_key),
    );
}

/// `custom_authority_tests/authorized_vesting_balance_create`: Bob may create
/// Alice's vesting balance only with a CDD policy vesting 800,000 seconds.
#[test]
fn authorized_vesting_balance_create() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        CddVestingPolicyInitializer, LinearVestingPolicyInitializer, VestingBalanceCreateOperation,
        VestingPolicyInitializer,
    };
    use protocol::types::ids::AssetId;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_vesting_balance_create", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob, charlie);
    fixture
        .fund(alice.id, Asset::new(500_000 * PRECISION, AssetId::default()))
        .unwrap();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let policy_start = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 86_400,
    );

    let vb_op = |fixture: &DatabaseFixture, policy: VestingPolicyInitializer| {
        let mut op = VestingBalanceCreateOperation {
            creator: alice.id,
            owner: charlie.id,
            amount: Asset::new(60_000, AssetId::default()),
            policy,
            ..VestingBalanceCreateOperation::default()
        };
        op.fee = fixture
            .db
            .current_fee_schedule()
            .calculate_fee_operation(&Operation::VestingBalanceCreate(op.clone()))
            .unwrap();
        op
    };
    let cdd = |seconds: u32| {
        VestingPolicyInitializer::Cdd(CddVestingPolicyInitializer {
            start_claim: policy_start,
            vesting_seconds: seconds,
        })
    };

    let original_vb_op = vb_op(&fixture, cdd(800_000));

    // Bob is not authorized to create the balance for Alice.
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::VestingBalanceCreate(original_vb_op.clone())], &bob_key),
    );

    // Alice authorizes Bob, asserting the policy is CDD with 800,000 seconds.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 1000,
    );
    authorize.operation_type = UnsignedInt(32); // vesting_balance_create
    authorize.restrictions = vec![Restriction::new(
        UnsignedInt(4), // vesting_balance_create::policy
        FunctionType::VariantAssert,
        RestrictionArgument::VariantAssertArgument((
            1, // cdd_vesting_policy_initializer
            vec![Restriction::new(
                UnsignedInt(1), // cdd_vesting_policy_initializer::vesting_seconds
                FunctionType::Eq,
                RestrictionArgument::Int64(800_000),
            )],
        )),
    )];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();
    fixture.generate_block();

    // A CDD policy with another duration rejects on the inner restriction.
    let op = vb_op(&fixture, cdd(86_400));
    expect_exception_string(
        "\"rejection_path\":[[0,0],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::VestingBalanceCreate(op)], &bob_key),
    );

    // A linear policy rejects with the variant reason.
    let linear = VestingPolicyInitializer::Linear(LinearVestingPolicyInitializer {
        begin_timestamp: policy_start,
        vesting_cliff_seconds: 800_000,
        vesting_duration_seconds: 40_000,
    });
    let op = vb_op(&fixture, linear);
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"incorrect_variant_type\"]]",
        push_signed(&mut fixture, vec![Operation::VestingBalanceCreate(op)], &bob_key),
    );

    // The original operation is accepted.
    push_signed(&mut fixture, vec![Operation::VestingBalanceCreate(original_vb_op)], &bob_key)
        .unwrap();
}

/// `custom_authority_tests/authorized_time_restrictions_1`: Bob may withdraw
/// from Alice's vesting balance only while the authority is valid.
#[test]
fn authorized_time_restrictions_1() {
    use chain_core::vesting::VestingBalanceIndex;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::operations::Operation;
    use protocol::ops::vesting::{
        InstantVestingPolicyInitializer, VestingBalanceCreateOperation,
        VestingBalanceWithdrawOperation, VestingPolicyInitializer,
    };
    use protocol::types::config::DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS;
    use protocol::types::ids::{AssetId, VestingBalanceId};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_time_restrictions_1", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob, charlie);
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let charlie_key = charlie.private_key.clone();
    fixture
        .fund(charlie.id, Asset::new(500_000 * PRECISION, AssetId::default()))
        .unwrap();
    let policy_start = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 86_400,
    );

    // Charlie creates an instant vesting balance owned by Alice.
    let mut vb_op = VestingBalanceCreateOperation {
        creator: charlie.id,
        owner: alice.id,
        amount: Asset::new(60_000, AssetId::default()),
        policy: VestingPolicyInitializer::Instant(InstantVestingPolicyInitializer {}),
        ..VestingBalanceCreateOperation::default()
    };
    vb_op.fee = fixture
        .db
        .current_fee_schedule()
        .calculate_fee_operation(&Operation::VestingBalanceCreate(vb_op.clone()))
        .unwrap();
    push_signed(&mut fixture, vec![Operation::VestingBalanceCreate(vb_op)], &charlie_key).unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    let balance_id = {
        let index = fixture.db.get_index_type::<VestingBalanceIndex>().unwrap();
        let id = index
            .indices()
            .by_account
            .find(&alice.id)
            .expect("Alice has a vesting balance");
        VestingBalanceId::from_object_id(*id.first().unwrap()).unwrap()
    };

    let withdraw_op = |fixture: &DatabaseFixture| {
        let mut op = VestingBalanceWithdrawOperation {
            vesting_balance: balance_id,
            owner: alice.id,
            amount: Asset::new(10_000, AssetId::default()),
            ..VestingBalanceWithdrawOperation::default()
        };
        op.fee = fixture
            .db
            .current_fee_schedule()
            .calculate_fee_operation(&Operation::VestingBalanceWithdraw(op.clone()))
            .unwrap();
        op
    };

    // Bob is not authorized yet.
    let op = withdraw_op(&fixture);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::VestingBalanceWithdraw(op)], &bob_key),
    );

    // Alice authorizes Bob until 3/5 of the maximum lifetime after the policy
    // start.
    let lifetime = i64::from(DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS);
    let end_time = chain_core::helpers::TimePointSec::new(
        policy_start.sec_since_epoch() + (lifetime * 3 / 5) as u32,
    );
    let before_end_time = chain_core::helpers::TimePointSec::new(
        policy_start.sec_since_epoch() + (lifetime / 5) as u32,
    );
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = end_time;
    authorize.operation_type = UnsignedInt(33); // vesting_balance_withdraw
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();

    // Within the validity window the withdrawal succeeds.
    fixture.generate_blocks_until(before_end_time, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let op = withdraw_op(&fixture);
    push_signed(&mut fixture, vec![Operation::VestingBalanceWithdraw(op)], &bob_key).unwrap();

    // After it expires the authority no longer applies.
    fixture
        .generate_blocks_until(
            chain_core::helpers::TimePointSec::new(end_time.sec_since_epoch() + 86_400),
            true,
            SKIP_ALL,
        )
        .unwrap();
    fixture.set_expiration();
    let op = withdraw_op(&fixture);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::VestingBalanceWithdraw(op)], &bob_key),
    );
}

/// `custom_authority_tests/authorized_time_restrictions_2`: Bob may update
/// Alice's call order only between the authority's `valid_from` and
/// `valid_to`.
#[test]
fn authorized_time_restrictions_2() {
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price, PriceFeed};
    use protocol::asset::market::CallOrderUpdateOperation;
    use protocol::core::operations::Operation;
    use protocol::types::config::DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::{borrow, publish_feed, update_feed_producers};

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_time_restrictions_2", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, feedproducer, alice, bob);
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let core = AssetId::default();
    let usd = fixture
        .create_bitasset("USDBIT", feedproducer.id, 100, IssuerPermissions::CHARGE_MARKET_FEE, 2, core, Safe::new(MAX_SHARE_SUPPLY), None, None)
        .unwrap();
    fixture.generate_block();
    update_feed_producers(&mut fixture, usd, &[feedproducer.id]);
    let mut feed = PriceFeed::default();
    feed.maintenance_collateral_ratio = 1750;
    feed.maximum_short_squeeze_ratio = 1100;
    feed.settlement_price = Price::new(Asset::new(1, usd), Asset::new(5, core));
    feed.core_exchange_rate = feed.settlement_price;
    publish_feed(&mut fixture, usd, feedproducer.id, &feed, None);

    let init_balance: i64 = 100 * PRECISION;
    fixture.fund(alice.id, Asset::new(init_balance, core)).unwrap();
    borrow(&mut fixture, alice.id, Asset::new(1000, usd), Asset::new(15_000, core));
    assert_eq!(fixture.get_balance(alice.id, usd), 1000);
    assert_eq!(fixture.get_balance(alice.id, core), init_balance - 15_000);

    let collateral_op = |fixture: &DatabaseFixture, collateral: i64| {
        let mut op = CallOrderUpdateOperation {
            funding_account: alice.id,
            delta_collateral: Asset::new(collateral, core),
            delta_debt: Asset::new(0, usd),
            ..CallOrderUpdateOperation::default()
        };
        op.fee = fixture
            .db
            .current_fee_schedule()
            .calculate_fee_operation(&Operation::CallOrderUpdate(op.clone()))
            .unwrap();
        op
    };

    // Alice updates her own call order, then Bob is not authorized.
    let op = collateral_op(&fixture, 1000);
    push_signed(&mut fixture, vec![Operation::CallOrderUpdate(op)], &alice_key).unwrap();
    let op = collateral_op(&fixture, 2000);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::CallOrderUpdate(op)], &bob_key),
    );

    // Alice authorizes Bob for a window in the future.
    let now = fixture.db.head_block_time().sec_since_epoch();
    let lifetime = DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS;
    let before_start = chain_core::helpers::TimePointSec::new(now + lifetime / 5);
    let start = chain_core::helpers::TimePointSec::new(now + lifetime * 2 / 5);
    let middle = chain_core::helpers::TimePointSec::new(now + lifetime * 3 / 5);
    let end = chain_core::helpers::TimePointSec::new(now + lifetime * 4 / 5);
    let after_end = chain_core::helpers::TimePointSec::new(end.sec_since_epoch() + 86_400);
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_from = start;
    authorize.valid_to = end;
    authorize.operation_type = UnsignedInt(3); // call_order_update
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key)
        .unwrap();

    // Before the window opens the authority does not apply.
    fixture.generate_blocks_until(before_start, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    publish_feed(&mut fixture, usd, feedproducer.id, &feed, None);
    let op = collateral_op(&fixture, 3000);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::CallOrderUpdate(op)], &bob_key),
    );

    // Inside the window it does.
    for (time, collateral) in [(start, 4000), (middle, 5000)] {
        fixture.generate_blocks_until(time, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
        publish_feed(&mut fixture, usd, feedproducer.id, &feed, None);
        let op = collateral_op(&fixture, collateral);
        push_signed(&mut fixture, vec![Operation::CallOrderUpdate(op)], &bob_key).unwrap();
    }

    // After the window closes it does not apply any more.
    fixture.generate_blocks_until(after_end, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    publish_feed(&mut fixture, usd, feedproducer.id, &feed, None);
    let op = collateral_op(&fixture, 6000);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::CallOrderUpdate(op)], &bob_key),
    );
}

/// `custom_authority_tests/authorized_time_restrictions_3`: a time-limited
/// authority for `asset_reserve`, created through an approved proposal, and
/// enforced only within its window.
#[test]
fn authorized_time_restrictions_3() {
    use chain_core::proposal::ProposalIndex;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price};
    use protocol::asset::asset_ops::AssetReserveOperation;
    use protocol::core::operations::{AssetIssueOperation, Operation, OpWrapper};
    use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
    use protocol::types::config::DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS;
    use protocol::types::ids::{AssetId, ProposalId};
    use protocol::types::permissions::DEFAULT_UIA_ASSET_ISSUER_PERMISSION;

    use crate::helpers::upgrade_to_lifetime_member;

    let mut fixture = DatabaseFixture::for_test("authorized_time_restrictions_3", "custom_authority_tests");
    fixture.set_expiration();
    actors!(fixture, assetissuer, feedproducer, alice, bob, charlie);
    let _ = feedproducer;
    fixture.fund(alice.id, Asset::new(100 * 100_000, AssetId::default())).unwrap();
    let issuer_key = assetissuer.private_key.clone();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();
    let charlie_key = charlie.private_key.clone();

    upgrade_to_lifetime_member(&mut fixture, assetissuer.id);
    let special = fixture
        .create_user_issued_asset_with(
            "SPECIALCOIN",
            assetissuer.id,
            DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
            Price::new(
                Asset::new(1, AssetId::new(1).unwrap()),
                Asset::new(1, AssetId::default()),
            ),
            2,
            0,
            parity_vectors::database_fixture::AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture.generate_block();

    let issue = |amount: i64, to: AccountId| AssetIssueOperation {
        issuer: assetissuer.id,
        asset_to_issue: Asset::new(amount, special),
        issue_to_account: to,
        ..AssetIssueOperation::default()
    };
    push_signed(
        &mut fixture,
        vec![
            Operation::AssetIssue(issue(1000, alice.id)),
            Operation::AssetIssue(issue(2000, charlie.id)),
        ],
        &issuer_key,
    )
    .unwrap();

    // Alice and Charlie each reserve 200 themselves.
    let reserve = |who: AccountId| AssetReserveOperation {
        payer: who,
        amount_to_reserve: Asset::new(200, special),
        ..AssetReserveOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::AssetReserve(reserve(alice.id))], &alice_key).unwrap();
    assert_eq!(fixture.get_balance(alice.id, special), 800);
    push_signed(&mut fixture, vec![Operation::AssetReserve(reserve(charlie.id))], &charlie_key).unwrap();
    assert_eq!(fixture.get_balance(charlie.id, special), 1800);

    // Alice authorizes Bob to reserve for her during a future window.
    let window = |fixture: &DatabaseFixture| {
        let now = fixture.db.head_block_time().sec_since_epoch();
        let lifetime = DEFAULT_MAX_CUSTOM_AUTHORITY_LIFETIME_SECONDS;
        [
            now + lifetime / 5,
            now + lifetime * 2 / 5,
            now + lifetime * 3 / 5,
            now + lifetime * 4 / 5,
        ]
    };
    let [before_start, start, middle, end] = window(&fixture);
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_from = chain_core::helpers::TimePointSec::new(start);
    authorize.valid_to = chain_core::helpers::TimePointSec::new(end);
    authorize.operation_type = UnsignedInt(15); // asset_reserve

    // Before the hardfork the create is rejected (twice, as in the C++).
    for _ in 0..2 {
        assert!(push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize.clone())], &alice_key).is_err());
    }

    // Advance past the hardfork and set the configuration.
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_bsip_40_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_blocks(5);
    set_custom_authority_options(&mut fixture);
    fixture.set_expiration();

    // The window is recomputed from the new head block time.
    let [before_start, start, middle, end] = window(&fixture);
    authorize.valid_from = chain_core::helpers::TimePointSec::new(start);
    authorize.valid_to = chain_core::helpers::TimePointSec::new(end);

    // The authority is created through a proposal.
    let now = fixture.db.head_block_time().sec_since_epoch();
    let proposal = ProposalCreateOperation {
        fee_paying_account: alice.id,
        proposed_ops: vec![OpWrapper {
            op: Operation::CustomAuthorityCreate(authorize),
        }],
        expiration_time: chain_core::helpers::TimePointSec::new(now + 86_400),
        ..ProposalCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::ProposalCreate(proposal)], &alice_key).unwrap();
    fixture.generate_block();

    let proposal_id = {
        let index = fixture.db.get_index_type::<ProposalIndex>().unwrap();
        let id = *index.indices().by_id.iter().next().expect("a proposal exists").0;
        ProposalId::from_object_id(id).unwrap()
    };
    let approve = ProposalUpdateOperation {
        proposal: proposal_id,
        fee_paying_account: alice.id,
        active_approvals_to_add: [alice.id].into_iter().collect(),
        ..ProposalUpdateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::ProposalUpdate(approve)], &alice_key).unwrap();

    // Before the window opens the authority does not apply.
    fixture
        .generate_blocks_until(chain_core::helpers::TimePointSec::new(before_start), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::AssetReserve(reserve(alice.id))], &bob_key),
    );

    // Inside the window it does.
    for (time, _) in [(start, 0), (middle, 1)] {
        fixture
            .generate_blocks_until(chain_core::helpers::TimePointSec::new(time), true, SKIP_ALL)
            .unwrap();
        fixture.set_expiration();
        bump_expiration(&mut fixture, 5);
        push_signed(&mut fixture, vec![Operation::AssetReserve(reserve(alice.id))], &bob_key).unwrap();
    }

    // After it closes it does not apply any more.
    fixture
        .generate_blocks_until(chain_core::helpers::TimePointSec::new(end + 86_400), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::AssetReserve(reserve(alice.id))], &bob_key),
    );
    assert_eq!(fixture.get_balance(alice.id, special), 400);
}

/// `custom_authority_tests/authorized_asset_creation`: Bob may create Alice's
/// UIAs only with symbols between "ACOIN." and "ACOIN.ZZZZZZZZZZZZZZZZ".
#[test]
fn authorized_asset_creation() {
    use fc_base::safe::Safe;
    use parity_vectors::actors;
    use protocol::asset::asset::{Asset, Price};
    use protocol::asset::asset_ops::AssetCreateOperation;
    use protocol::types::config::MAX_SHARE_SUPPLY;
    use protocol::types::ids::AssetId;
    use protocol::types::permissions::IssuerPermissions;

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_asset_creation", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice, bob);
    fixture.fund(alice.id, Asset::new(500_000 * PRECISION, AssetId::default())).unwrap();
    upgrade_to_lifetime_member(&mut fixture, alice.id);
    fixture.fund(bob.id, Asset::new(200_000 * PRECISION, AssetId::default())).unwrap();
    let alice_key = alice.private_key.clone();
    let bob_key = bob.private_key.clone();

    // `create_uia(name, issuer, white_list)`.
    let create_uia = |name: &str, issuer: AccountId| {
        let mut op = AssetCreateOperation {
            issuer,
            symbol: name.to_string(),
            precision: 2,
            ..AssetCreateOperation::default()
        };
        op.common_options.max_supply = Safe::new(MAX_SHARE_SUPPLY);
        op.common_options.core_exchange_rate = Price::new(
            Asset::new(1, AssetId::new(1).unwrap()),
            Asset::new(1, AssetId::default()),
        );
        op.common_options.flags = IssuerPermissions::WHITE_LIST;
        op.common_options.issuer_permissions = IssuerPermissions::WHITE_LIST;
        op.common_options.market_fee_percent = 0;
        op
    };

    // Alice creates ACOIN herself.
    push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia("ACOIN", alice.id))], &alice_key).unwrap();

    // Bob cannot create ACOIN.BOB for Alice yet.
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia("ACOIN.BOB", alice.id))], &bob_key),
    );

    // Alice authorizes Bob for the ACOIN.* symbol range.
    let mut authorize = CustomAuthorityCreateOperation::default();
    authorize.account = alice.id;
    authorize.auth.account_auths.insert(bob.id, 1);
    authorize.auth.weight_threshold = 1;
    authorize.enabled = true;
    authorize.valid_to = chain_core::helpers::TimePointSec::new(
        fixture.db.head_block_time().sec_since_epoch() + 86_400,
    );
    authorize.operation_type = UnsignedInt(10); // asset_create
    authorize.restrictions = vec![
        Restriction::new(
            UnsignedInt(2), // asset_create::symbol
            FunctionType::Gt,
            RestrictionArgument::String("ACOIN.".to_string()),
        ),
        Restriction::new(
            UnsignedInt(2),
            FunctionType::Le,
            RestrictionArgument::String("ACOIN.ZZZZZZZZZZZZZZZZ".to_string()),
        ),
    ];
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key).unwrap();

    // Below the range.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia("ABCOIN", alice.id))], &bob_key),
    );
    // Above the range.
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia("BOB", alice.id))], &bob_key),
    );

    // Inside the range.
    for name in ["ACOIN.BOB", "ACOIN.CHARLIE", "ACOIN.DIANA"] {
        bump_expiration(&mut fixture, 5);
        push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia(name, alice.id))], &bob_key).unwrap();
    }

    // Bob, a lifetime member, creates his own assets.
    upgrade_to_lifetime_member(&mut fixture, bob.id);
    for name in ["AACOIN", "AACOIN.TEST"] {
        bump_expiration(&mut fixture, 5);
        push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia(name, bob.id))], &bob_key).unwrap();
    }

    // Bob still cannot create Alice's AACOIN.BOB: it is below her range.
    bump_expiration(&mut fixture, 5);
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::AssetCreate(create_uia("AACOIN.BOB", alice.id))], &bob_key),
    );
}

/// `custom_authority_tests/authorized_voting_key`: a key may only change an
/// account's votes, not its owner/active keys, special authorities or memo key.
#[test]
fn authorized_voting_key() {
    use chain_core::account::AccountObject;
    use chain_core::governance::WitnessObject;
    use parity_vectors::{actors, keys};
    use protocol::asset::asset::Asset;
    use protocol::auth::account::{AccountOptions, AccountUpdateOperation};
    use protocol::auth::authority::Authority;
    use protocol::auth::special_authority::{NoSpecialAuthority, SpecialAuthority};
    use protocol::types::ids::AssetId;

    use crate::helpers::upgrade_to_lifetime_member;

    // `GRAPHENE_BLOCKCHAIN_PRECISION`.
    const PRECISION: i64 = 100_000;

    let mut fixture = DatabaseFixture::for_test("authorized_voting_key", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, alice);
    fixture.fund(alice.id, Asset::new(500_000 * PRECISION, AssetId::default())).unwrap();
    upgrade_to_lifetime_member(&mut fixture, alice.id);
    let alice_key = alice.private_key.clone();

    let witness0 = fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .next()
        .copied()
        .expect("a witness is active");
    let witness0_vote_id = fixture
        .db
        .get::<WitnessObject>(witness0.to_object_id())
        .unwrap()
        .vote_id;
    let alice_options = fixture
        .db
        .get::<AccountObject>(alice.id.to_object_id())
        .unwrap()
        .options
        .clone();

    let some_private_key = keys::generate_private_key("some key");
    let some_public_key = keys::public_key_of(&some_private_key);

    // The key is not authorized to vote for alice.
    let mut vote_options = alice_options.clone();
    vote_options.votes.insert(witness0_vote_id);
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(
            &mut fixture,
            vec![Operation::AccountUpdate(AccountUpdateOperation {
                account: alice.id,
                new_options: Some(vote_options.clone()),
                ..AccountUpdateOperation::default()
            })],
            &some_private_key,
        ),
    );

    // Alice authorizes the key to update only the votes (and keep the memo).
    let authorize = CustomAuthorityCreateOperation {
        account: alice.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 86_400,
        ),
        operation_type: UnsignedInt(6), // account_update
        auth: {
            let mut auth = Authority::default();
            auth.key_auths.insert(some_public_key, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![
            Restriction::new(
                UnsignedInt(2), // account_update::owner
                FunctionType::Eq,
                RestrictionArgument::Void(protocol::auth::compat::VoidT),
            ),
            Restriction::new(
                UnsignedInt(3), // account_update::active
                FunctionType::Eq,
                RestrictionArgument::Void(protocol::auth::compat::VoidT),
            ),
            Restriction::new(
                UnsignedInt(5), // account_update::extensions
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(1), // ext::owner_special_authority
                    FunctionType::Eq,
                    RestrictionArgument::Void(protocol::auth::compat::VoidT),
                )]),
            ),
            Restriction::new(
                UnsignedInt(5),
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(2), // ext::active_special_authority
                    FunctionType::Eq,
                    RestrictionArgument::Void(protocol::auth::compat::VoidT),
                )]),
            ),
            Restriction::new(
                UnsignedInt(4), // account_update::new_options
                FunctionType::Attr,
                RestrictionArgument::VectorRestriction(vec![Restriction::new(
                    UnsignedInt(0), // account_options::memo_key
                    FunctionType::Eq,
                    RestrictionArgument::PublicKey(alice_options.memo_key),
                )]),
            ),
        ],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &alice_key).unwrap();

    let key_authority = || {
        let mut auth = Authority::default();
        auth.weight_threshold = 1;
        auth.key_auths.insert(some_public_key, 1);
        auth
    };
    let no_special = || SpecialAuthority::NoSpecialAuthority(NoSpecialAuthority);

    // Changing the owner is rejected by restriction 0.
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AccountUpdate(AccountUpdateOperation {
                account: alice.id,
                owner: Some(key_authority()),
                ..AccountUpdateOperation::default()
            })],
            &some_private_key,
        ),
    );

    // Changing the active key is rejected by restriction 1.
    expect_exception_string(
        "\"rejection_path\":[[0,1],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AccountUpdate(AccountUpdateOperation {
                account: alice.id,
                active: Some(key_authority()),
                ..AccountUpdateOperation::default()
            })],
            &some_private_key,
        ),
    );

    // Setting a special owner authority is rejected by restriction 2.
    expect_exception_string(
        "\"rejection_path\":[[0,2],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AccountUpdate(AccountUpdateOperation {
                account: alice.id,
                extensions: {
                    let mut ext = protocol::auth::compat::Extension::<protocol::auth::account::AccountUpdateExt>::default();
                    ext.value.owner_special_authority = Some(no_special());
                    ext
                },
                ..AccountUpdateOperation::default()
            })],
            &some_private_key,
        ),
    );

    // Setting a special active authority is rejected by restriction 3.
    expect_exception_string(
        "\"rejection_path\":[[0,3],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AccountUpdate(AccountUpdateOperation {
                account: alice.id,
                extensions: {
                    let mut ext = protocol::auth::compat::Extension::<protocol::auth::account::AccountUpdateExt>::default();
                    ext.value.active_special_authority = Some(no_special());
                    ext
                },
                ..AccountUpdateOperation::default()
            })],
            &some_private_key,
        ),
    );

    // Changing the memo key is rejected by restriction 4.
    let mut memo_options = alice_options.clone();
    memo_options.memo_key = some_public_key;
    expect_exception_string(
        "\"rejection_path\":[[0,4],[0,0],[2,\"predicate_was_false\"]]",
        push_signed(
            &mut fixture,
            vec![Operation::AccountUpdate(AccountUpdateOperation {
                account: alice.id,
                new_options: Some(memo_options),
                ..AccountUpdateOperation::default()
            })],
            &some_private_key,
        ),
    );

    // Changing the votes is allowed.
    push_signed(
        &mut fixture,
        vec![Operation::AccountUpdate(AccountUpdateOperation {
            account: alice.id,
            new_options: Some(vote_options),
            ..AccountUpdateOperation::default()
        })],
        &some_private_key,
    )
    .unwrap();
    assert!(fixture
        .db
        .get::<AccountObject>(alice.id.to_object_id())
        .unwrap()
        .options
        .votes
        .contains(&witness0_vote_id));
}

/// `custom_authority_tests/authorized_change_witness_signing_key`: a key may
/// change a witness's signing key but not its URL.
#[test]
fn authorized_change_witness_signing_key() {
    use chain_core::governance::WitnessIndex;
    use parity_vectors::{actors, keys};
    use protocol::ops::governance::WitnessUpdateOperation;

    use crate::helpers::upgrade_to_lifetime_member;

    let mut fixture = DatabaseFixture::for_test("authorized_change_witness_signing_key", "custom_authority_tests");
    enable_custom_authorities(&mut fixture);
    fixture.set_expiration();
    actors!(fixture, witness0);
    let witness_key = witness0.private_key.clone();
    upgrade_to_lifetime_member(&mut fixture, witness0.id);
    fixture.generate_block();
    fixture.create_witness(witness0.id, &witness_key).unwrap();
    fixture.generate_block();

    let witness_object = {
        let index = fixture.db.get_index_type::<WitnessIndex>().unwrap();
        index
            .indices()
            .by_account
            .find(&witness0.id)
            .map(|id| fixture.db.get::<chain_core::governance::WitnessObject>(*id).unwrap().clone())
            .expect("witness0 is a witness")
    };
    assert_eq!(witness_object.witness_account, witness0.id);

    let some_private_key = keys::generate_private_key("some key");
    let some_public_key = keys::public_key_of(&some_private_key);
    let alternate_signing_private_key = keys::generate_private_key("some signing key");
    let alternate_signing_public_key = keys::public_key_of(&alternate_signing_private_key);
    assert_ne!(witness_object.signing_key, alternate_signing_public_key);

    // Changing the signing key is not authorized yet.
    let update_signing_key = WitnessUpdateOperation {
        witness: protocol::types::ids::WitnessId::from_object_id(witness_object.base.id).unwrap(),
        witness_account: witness_object.witness_account,
        new_signing_key: Some(alternate_signing_public_key),
        ..WitnessUpdateOperation::default()
    };
    expect_exception_string(
        "\"rejected_custom_auths\":[]",
        push_signed(&mut fixture, vec![Operation::WitnessUpdate(update_signing_key)], &some_private_key),
    );

    // The witness authorizes the key to update it, but only without a URL.
    let authorize = CustomAuthorityCreateOperation {
        account: witness0.id,
        enabled: true,
        valid_to: chain_core::helpers::TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch() + 86_400,
        ),
        operation_type: UnsignedInt(21), // witness_update
        auth: {
            let mut auth = protocol::auth::authority::Authority::default();
            auth.key_auths.insert(some_public_key, 1);
            auth.weight_threshold = 1;
            auth
        },
        restrictions: vec![Restriction::new(
            UnsignedInt(3), // witness_update::new_url
            FunctionType::Eq,
            RestrictionArgument::Void(protocol::auth::compat::VoidT),
        )],
        ..CustomAuthorityCreateOperation::default()
    };
    push_signed(&mut fixture, vec![Operation::CustomAuthorityCreate(authorize)], &witness_key).unwrap();

    // Setting a URL is rejected.
    let update_url = WitnessUpdateOperation {
        witness: protocol::types::ids::WitnessId::from_object_id(witness_object.base.id).unwrap(),
        witness_account: witness_object.witness_account,
        new_url: Some("NEW_URL".to_string()),
        ..WitnessUpdateOperation::default()
    };
    expect_exception_string(
        "\"rejection_path\":[[0,0],[2,\"predicate_was_false\"]]",
        push_signed(&mut fixture, vec![Operation::WitnessUpdate(update_url)], &some_private_key),
    );

    // Changing only the signing key succeeds.
    push_signed(
        &mut fixture,
        vec![Operation::WitnessUpdate(WitnessUpdateOperation {
            witness: protocol::types::ids::WitnessId::from_object_id(witness_object.base.id).unwrap(),
            witness_account: witness_object.witness_account,
            new_signing_key: Some(alternate_signing_public_key),
            ..WitnessUpdateOperation::default()
        })],
        &some_private_key,
    )
    .unwrap();
    let updated = {
        let index = fixture.db.get_index_type::<WitnessIndex>().unwrap();
        let id = *index.indices().by_account.find(&witness_object.witness_account).unwrap();
        fixture.db.get::<chain_core::governance::WitnessObject>(id).unwrap().clone()
    };
    assert_eq!(updated.witness_account, witness_object.witness_account);
    assert_eq!(updated.signing_key, alternate_signing_public_key);
}
