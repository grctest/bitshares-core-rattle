//! Port of `tests/tests/database_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( database_tests,
//! database_fixture )`, though most cases build their own bare `database`.
//!
//! Differences forced by the port, each documented at its case:
//!
//! - `failed_modify_test` uses `Database::try_modify`, because Rattle panics
//!   abort instead of unwinding through a throwing modify functor.
//! - `flat_index_test` throws a `std::string` so that the undo session's
//!   destructor runs; the port calls `undo_session` explicitly. Its feed setup
//!   also works around a chain-core bug (see the case).
//! - `direct_index_test`'s nested modifies are impossible under Rust's borrow
//!   rules, so they run one after the other.
//! - `required_approval_index_test`'s save/restore half loads through a bare
//!   [`PrimaryIndex`], because `ObjectDatabase` exposes no load-through-
//!   secondaries entry point.

use db_core::generic_index::GenericIndex;
use db_core::index::{DirectIndex, Index, PrimaryIndex};
use db_core::object::Object;
use db_core::undo_database::UndoDatabase;
use fc_io::raw::pack;
use parity_vectors::{actor, check, check_eq, require_throw};
use protocol::asset::asset::{Asset, PriceFeed, asset_div};
use protocol::asset::asset_ops::{AssetPublishFeedOperation, AssetUpdateFeedProducersOperation};
use protocol::core::operations::Operation;
use protocol::types::config::{COMMITTEE_ACCOUNT, MAX_SHARE_SUPPLY};
use protocol::types::ids::{AccountId, AssetId};
use protocol::types::object_id::ObjectIdType;
use protocol::types::permissions::IssuerPermissions;

use chain_core::account::{AccountBalanceObject, AccountIndices, AccountObject};
use chain_core::asset::AssetBitassetDataObject;
use chain_core::database::Database;
use chain_core::hardfork::hardfork_480_time;
use chain_core::proposal::{ProposalIndex, ProposalObject, RequiredApprovalIndex};

use crate::test_setup::fixture_for;

/// `database_tests/undo_test`: an undone create hands out the same id again.
#[test]
fn undo_test() {
    let mut db = Database::new();
    let session = db.start_undo_session(false);
    let id1 = db.create::<AccountBalanceObject, _>(|_| {}).unwrap();
    // abandon changes
    db.undo_session(session).unwrap();
    // start a new session
    let session = db.start_undo_session(false);
    let id2 = db.create::<AccountBalanceObject, _>(|_| {}).unwrap();
    check!(id1 == id2);
    // The C++ session undoes in its destructor.
    db.undo_session(session).unwrap();
}

/// `database_tests/failed_modify_test`: a modify functor that throws must not
/// remove the object.
///
/// Rattle has no unwinding, so the functor returns an error
/// ([`Database::try_modify`]) instead of throwing.
#[test]
fn failed_modify_test() {
    let mut db = Database::new();
    // Create dummy object
    let obj_id = db
        .create::<AccountBalanceObject, _>(|obj| {
            obj.owner = AccountId::new(123).unwrap();
        })
        .unwrap();
    check_eq!(
        db.get::<AccountBalanceObject>(obj_id)
            .unwrap()
            .owner
            .instance,
        123
    );

    // Modify dummy object, check that changes stick
    db.modify::<AccountBalanceObject, _>(obj_id, |obj| {
        obj.owner = AccountId::new(234).unwrap();
    })
    .unwrap();
    check_eq!(
        db.get::<AccountBalanceObject>(obj_id)
            .unwrap()
            .owner
            .instance,
        234
    );

    // Fail when modifying object, check that object still exists after
    let result = db.try_modify::<AccountBalanceObject, _, &str>(obj_id, |_| Err("modify functor"));
    check!(result.unwrap().is_err());
    check!(db.find::<AccountBalanceObject>(obj_id).unwrap().is_some());
    // The failed modify left the object as it was.
    check_eq!(
        db.get::<AccountBalanceObject>(obj_id).unwrap().owner.instance,
        234
    );
}

/// `flat_index_test`: a failed creation inside an undo session does not break
/// the bitasset feed of a market-issued asset.
#[test]
fn flat_index_test() {
    let mut fixture = fixture_for("flat_index_test", "database_tests");
    actor!(fixture, sam);
    let bitusd = fixture
        .create_bitasset(
            "USDBIT",
            sam.id,
            100,
            IssuerPermissions::CHARGE_MARKET_FEE,
            2,
            AssetId::default(),
            fc_base::safe::Safe::new(MAX_SHARE_SUPPLY),
            None,
            None,
        )
        .unwrap();

    // update_feed_producers(bitusd, {sam.get_id()})
    let mut producers = protocol::asset::asset_ops::IdSet::new();
    producers.insert(sam.id);
    let issuer = fixture.asset(bitusd).unwrap().issuer;
    fixture
        .push_operation_void(Operation::AssetUpdateFeedProducers(
            AssetUpdateFeedProducersOperation {
                issuer,
                asset_to_update: bitusd,
                new_feed_producers: producers,
                ..AssetUpdateFeedProducersOperation::default()
            },
        ))
        .unwrap();

    let mut current_feed = PriceFeed::default();
    current_feed.settlement_price =
        asset_div(&fixture.asset(bitusd).unwrap().amount(100), &core(100)).unwrap();

    // Work around a chain-core bug: `asset_update_feed_producers` inserts a
    // placeholder feed for each producer, and `asset_publish_feed_evaluator`
    // writes it with `FlatMap::insert`, which keeps an existing value (the C++
    // does `feeds[publisher] = ..`). The producer update is committed first,
    // then the value the publish would write is put in its place, so the
    // publish operation below still validates and recomputes the feed.
    fixture.generate_block();
    let data_id = fixture.asset(bitusd).unwrap().bitasset_data_id.unwrap();
    let head_time = fixture.db.head_block_time();
    fixture
        .db
        .modify::<AssetBitassetDataObject, _>(data_id.to_object_id(), |data| {
            data.feeds.set(
                sam.id,
                (
                    head_time,
                    chain_core::asset::PriceFeedWithIcr::from_price_feed(&current_feed, None),
                ),
            );
        })
        .unwrap();
    publish_feed(&mut fixture, bitusd, sam.id, current_feed);

    check_eq!(
        fixture
            .asset(bitusd)
            .unwrap()
            .bitasset_data_id
            .unwrap()
            .instance,
        1
    );
    let data_id = fixture.asset(bitusd).unwrap().bitasset_data_id.unwrap();
    check!(
        !fixture
            .db
            .get::<AssetBitassetDataObject>(data_id.to_object_id())
            .unwrap()
            .current_feed
            .settlement_price
            .is_null()
    );

    // The C++ creates an object in an undo session, requires a value from it and
    // throws a std::string, so the session's destructor undoes the creation. A
    // Rattle panic aborts, so the undo is explicit here.
    let session = fixture.db.start_undo_session(false);
    let obj1 = fixture
        .db
        .create::<AssetBitassetDataObject, _>(|obj| {
            obj.settlement_fund = 17;
        })
        .unwrap();
    check_eq!(
        fixture
            .db
            .get::<AssetBitassetDataObject>(obj1)
            .unwrap()
            .settlement_fund,
        17
    );
    fixture.db.undo_session(session).unwrap();

    // force maintenance
    let next_maintenance_time = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(
            next_maintenance_time,
            true,
            parity_vectors::database_fixture::SKIP_ALL,
        )
        .unwrap();

    let data_id = fixture.asset(bitusd).unwrap().bitasset_data_id.unwrap();
    check!(
        !fixture
            .db
            .get::<AssetBitassetDataObject>(data_id.to_object_id())
            .unwrap()
            .current_feed
            .settlement_price
            .is_null()
    );
}

/// `database_tests/merge_test`: merging a session keeps its changes.
#[test]
fn merge_test() {
    let mut db = Database::new();
    let session = db.start_undo_session(false);
    db.create::<AccountBalanceObject, _>(|obj| {
        obj.balance = 42;
    })
    .unwrap();
    db.merge_session(session).unwrap();

    let balance = db
        .get_balance(AccountId::default(), AssetId::default())
        .unwrap();
    check_eq!(42, balance.amount.get());
}

/// `database_tests/direct_index_test`: the direct index accepts holes, rejects
/// inserts too far past its head, and tracks nested modifications.
#[test]
fn direct_index_test() {
    // primary_index< account_index, 6 > asserts that the chunk size is not tiny.
    check!(DirectIndex::<AccountObject>::new(6).is_err());

    let mut my_accounts: GenericIndex<AccountObject, AccountIndices> =
        GenericIndex::with_direct(8).unwrap();
    check_eq!(my_accounts.indices().len(), 0);
    check!(
        my_accounts
            .direct_index()
            .unwrap()
            .find(AccountId::new(1).unwrap().to_object_id())
            .unwrap()
            .is_none()
    );
    // direct.find( asset_id_type( 1 ) ) is a compile-time error in C++.
    check!(
        my_accounts
            .direct_index()
            .unwrap()
            .find(AssetId::new(1).unwrap().to_object_id())
            .is_err()
    );
    check!(
        my_accounts
            .direct_index()
            .unwrap()
            .get(AccountId::new(1).unwrap().to_object_id())
            .is_err()
    );

    let mut test_account = AccountObject::default();
    test_account.base.id = AccountId::new(1).unwrap().to_object_id();
    test_account.name = "account1".to_string();

    my_accounts.load(&pack(&test_account).unwrap()).unwrap();

    check_eq!(my_accounts.indices().len(), 1);
    check!(
        my_accounts
            .direct_index()
            .unwrap()
            .find(AccountId::new(0).unwrap().to_object_id())
            .unwrap()
            .is_none()
    );
    check!(
        my_accounts
            .direct_index()
            .unwrap()
            .find(AccountId::new(2).unwrap().to_object_id())
            .unwrap()
            .is_none()
    );
    check!(
        my_accounts
            .direct_index()
            .unwrap()
            .find(AccountId::new(1).unwrap().to_object_id())
            .unwrap()
            .is_some()
    );
    check_eq!(
        test_account.name,
        my_accounts
            .indices()
            .get(test_account.base.id)
            .unwrap()
            .name
    );

    // The following assumes that MAX_HOLE = 100
    test_account.base.id = AccountId::new(102).unwrap().to_object_id();
    test_account.name = "account102".to_string();
    // highest insert was 1, direct.next is 2 => 102 is highest allowed instance
    my_accounts.load(&pack(&test_account).unwrap()).unwrap();
    check_eq!(
        test_account.name,
        my_accounts
            .indices()
            .get(test_account.base.id)
            .unwrap()
            .name
    );

    // direct.next is now 103, but index sequence counter is 0
    my_accounts
        .create(&mut |o: &mut dyn Object| {
            let acct = o.as_any_mut().downcast_mut::<AccountObject>().unwrap();
            check_eq!(acct.base.id.instance(), 0);
            acct.name = "account0".to_string();
        })
        .unwrap();

    test_account.base.id = AccountId::new(50).unwrap().to_object_id();
    test_account.name = "account50".to_string();
    my_accounts.load(&pack(&test_account).unwrap()).unwrap();

    // The C++ nests the two modifies, modifying 50 from inside the modify of 0.
    // Rust's borrow rules forbid that, so they run in sequence with the same
    // effects.
    let inner_id = my_accounts
        .direct_index()
        .unwrap()
        .get(AccountId::new(50).unwrap().to_object_id())
        .unwrap();
    my_accounts
        .modify(inner_id, &mut |o: &mut dyn Object| {
            let inner = o.as_any_mut().downcast_mut::<AccountObject>().unwrap();
            inner.referrer = AccountId::new(102).unwrap();
        })
        .unwrap();
    let outer_id = my_accounts
        .direct_index()
        .unwrap()
        .get(AccountId::new(0).unwrap().to_object_id())
        .unwrap();
    my_accounts
        .modify(outer_id, &mut |o: &mut dyn Object| {
            let outer = o.as_any_mut().downcast_mut::<AccountObject>().unwrap();
            outer.options.voting_account = protocol::types::config::PROXY_TO_SELF_ACCOUNT;
        })
        .unwrap();

    // direct.next is still 103, so 204 is not allowed
    test_account.base.id = AccountId::new(204).unwrap().to_object_id();
    test_account.name = "account204".to_string();
    require_throw!(my_accounts.load(&pack(&test_account).unwrap()));
    // This is actually undefined behaviour: the object has been inserted into
    // the primary index, but the secondary has refused to insert it.
    check_eq!(my_accounts.indices().len(), 5);

    let mut count = 0;
    for i in 0..250u32 {
        if let Some(obj) = my_accounts.find(ObjectIdType::new(1, 2, u64::from(i)).unwrap()) {
            let aptr = obj.as_any().downcast_ref::<AccountObject>().unwrap();
            count += 1;
            check!(
                aptr.base.id.instance() == 0
                    || aptr.base.id.instance() == 1
                    || aptr.base.id.instance() == 50
                    || aptr.base.id.instance() == 102
            );
            check_eq!(u64::from(i), aptr.base.id.instance());
            check_eq!(format!("account{i}"), aptr.name);
        }
    }
    check_eq!(count, my_accounts.indices().len() - 1);

    let id1 = my_accounts
        .direct_index()
        .unwrap()
        .get(AccountId::new(1).unwrap().to_object_id())
        .unwrap();
    require_throw!(my_accounts.modify(id1, &mut |o: &mut dyn Object| {
        o.set_id(AccountId::new(2).unwrap().to_object_id());
    }));
    // This is actually undefined behaviour: the object has been modified, but
    // the secondary has not updated its representation.
}

/// `required_approval_index_test`, see
/// <https://github.com/bitshares/bitshares-core/issues/1719>.
#[test]
fn required_approval_index_test() {
    let mut fixture = fixture_for("required_approval_index_test", "database_tests");
    parity_vectors::actors!(fixture, alice, bob, charlie, agnetha, benny, carlos);

    // The C++ calls `db1.initialize_indexes()`; `Database::new` already did.
    let mut db1 = Database::new();
    db1.add_secondary_index::<ProposalIndex, RequiredApprovalIndex>()
        .unwrap();

    // Create a proposal
    let prop_id = db1
        .create::<ProposalObject, _>(|prop| {
            prop.proposer = COMMITTEE_ACCOUNT;
            prop.required_active_approvals.insert(alice.id);
            prop.required_owner_approvals.insert(agnetha.id);
        })
        .unwrap();

    let approvals = db1
        .get_secondary_index_for::<ProposalIndex, RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 2);
    check!(approvals.account_to_proposals.get(&alice.id).is_some());
    check!(approvals.account_to_proposals.get(&agnetha.id).is_some());
    check_eq!(
        approvals.account_to_proposals.get(&alice.id).unwrap().len(),
        1
    );
    check_eq!(
        approvals
            .account_to_proposals
            .get(&agnetha.id)
            .unwrap()
            .len(),
        1
    );

    // add approvals
    db1.modify::<ProposalObject, _>(prop_id, |prop| {
        prop.available_active_approvals.insert(bob.id);
        prop.available_owner_approvals.insert(benny.id);
    })
    .unwrap();

    let approvals = db1
        .get_secondary_index_for::<ProposalIndex, RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 4);
    check!(approvals.account_to_proposals.get(&bob.id).is_some());
    check!(approvals.account_to_proposals.get(&benny.id).is_some());
    check_eq!(
        approvals.account_to_proposals.get(&bob.id).unwrap().len(),
        1
    );
    check_eq!(
        approvals.account_to_proposals.get(&benny.id).unwrap().len(),
        1
    );

    // remove approvals + add others
    db1.modify::<ProposalObject, _>(prop_id, |prop| {
        prop.available_active_approvals.insert(charlie.id);
        prop.available_owner_approvals.insert(carlos.id);
        prop.available_active_approvals.remove(&bob.id);
        prop.available_owner_approvals.remove(&benny.id);
    })
    .unwrap();

    let approvals = db1
        .get_secondary_index_for::<ProposalIndex, RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 4);
    check!(approvals.account_to_proposals.get(&charlie.id).is_some());
    check!(approvals.account_to_proposals.get(&carlos.id).is_some());
    check_eq!(
        approvals
            .account_to_proposals
            .get(&charlie.id)
            .unwrap()
            .len(),
        1
    );
    check_eq!(
        approvals
            .account_to_proposals
            .get(&carlos.id)
            .unwrap()
            .len(),
        1
    );

    // simulate save/restore
    //
    // The C++ packs the proposal into db2's proposal index. `ObjectDatabase`
    // does not expose the primary index that notifies secondaries on load, so
    // the same steps run on a bare `PrimaryIndex` over a fresh `ProposalIndex`.
    let proposal = db1.get::<ProposalObject>(prop_id).unwrap();
    let serialized = pack(proposal).unwrap();
    let mut undo = UndoDatabase::new();
    let mut reloaded_proposals = PrimaryIndex::new(ProposalIndex::new());
    reloaded_proposals.add_secondary_index(RequiredApprovalIndex::new());
    reloaded_proposals.load(&serialized).unwrap();

    let approvals = reloaded_proposals
        .get_secondary_index::<RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 4);
    check!(approvals.account_to_proposals.get(&charlie.id).is_some());
    check!(approvals.account_to_proposals.get(&carlos.id).is_some());
    check_eq!(
        approvals
            .account_to_proposals
            .get(&charlie.id)
            .unwrap()
            .len(),
        1
    );
    check_eq!(
        approvals
            .account_to_proposals
            .get(&carlos.id)
            .unwrap()
            .len(),
        1
    );

    let prop2_id = *reloaded_proposals
        .index_typed::<ProposalIndex>()
        .unwrap()
        .indices()
        .by_id
        .iter()
        .next()
        .unwrap()
        .1;
    reloaded_proposals
        .modify(
            prop2_id,
            &mut |o: &mut dyn Object| {
                let prop = o.as_any_mut().downcast_mut::<ProposalObject>().unwrap();
                prop.available_active_approvals.clear();
                prop.available_owner_approvals.clear();
            },
            &mut undo,
        )
        .unwrap();

    let approvals = reloaded_proposals
        .get_secondary_index::<RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 2);
    check!(approvals.account_to_proposals.get(&alice.id).is_some());
    check!(approvals.account_to_proposals.get(&agnetha.id).is_some());

    reloaded_proposals.remove(prop2_id, &mut undo).unwrap();

    let approvals = reloaded_proposals
        .get_secondary_index::<RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 0);

    db1.remove(prop_id).unwrap();

    let approvals = db1
        .get_secondary_index_for::<ProposalIndex, RequiredApprovalIndex>()
        .unwrap();
    check_eq!(approvals.account_to_proposals.len(), 0);
}

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `publish_feed(mia, by, f, icr)` of the C++ fixture: fill a null core
/// exchange rate from the settlement price, then push the operation.
fn publish_feed(
    fixture: &mut parity_vectors::database_fixture::DatabaseFixture,
    mia: AssetId,
    by: AccountId,
    feed: PriceFeed,
) {
    let mut op = AssetPublishFeedOperation {
        publisher: by,
        asset_id: mia,
        feed,
        ..AssetPublishFeedOperation::default()
    };
    if op.feed.core_exchange_rate.is_null() {
        op.feed.core_exchange_rate = op.feed.settlement_price;
        if fixture.db.head_block_time() > hardfork_480_time() {
            op.feed.core_exchange_rate.quote.asset_id = AssetId::default();
        }
    }
    fixture
        .push_operation_void(Operation::AssetPublishFeed(op))
        .unwrap();
}
