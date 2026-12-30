//! Port of `tests/tests/smartcoin_tests.cpp`.
//!
//! The C++ suite is `BOOST_FIXTURE_TEST_SUITE( smartcoin_tests, database_fixture )`.
//! It drives witness voting and price feeds on the chain database, so the port
//! uses [`DatabaseFixture`] and the feed/vote helpers of [`crate::helpers`].
//!
//! `bsip36_additional` invokes `bsip36` with `INVOKE`, which runs the case body
//! on the same fixture; the port factors the body into [`pass_bsip36`] and both
//! tests call it, as `bsip86_tests` does.
//!
//! Note on `INITIAL_WITNESS_COUNT`: the C++ header defines it as 9, and the
//! active witness set of the genesis is indeed 9 (the case's own comment
//! saying 10 is stale).

use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check_eq};
use protocol::asset::asset::{Asset, PriceFeed};
use protocol::asset::asset_ops::{
    AssetUpdateBitassetOperation, AssetUpdateOperation,
};
use protocol::auth::account::AccountUpdateOperation;
use protocol::auth::vote::{VoteIdType, VoteType};
use protocol::core::base::TimePointSec;
use protocol::core::operations::Operation;
use protocol::types::ids::{AccountId, AssetId};

use chain_core::asset::AssetBitassetDataObject;
use chain_core::governance::WitnessObject;
use chain_core::hardfork::hardfork_core_518_time;

use crate::helpers::{
    create_bitasset_cpp_defaults, publish_feed, update_feed_producers,
    vote_for_committee_and_witnesses,
};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

/// `asset / asset`: a price, with the C++ assertion that the assets differ.
fn price(base: Asset, quote: Asset) -> protocol::asset::asset::Price {
    protocol::asset::asset::asset_div(&base, &quote).unwrap()
}

/// The account of a fresh witness, created by `actors!`; the pair is
/// `(account id, witness id, private key)`.
fn witness_vote_id(fixture: &DatabaseFixture, witness: protocol::types::ids::WitnessId) -> VoteIdType {
    fixture
        .db
        .get::<WitnessObject>(witness.to_object_id())
        .unwrap()
        .vote_id
}

/// `account_update` that adds a witness vote to an account, as the C++ block
/// does.
fn add_witness_vote(
    fixture: &mut DatabaseFixture,
    account: AccountId,
    witness: protocol::types::ids::WitnessId,
    key: &platform_crypto::ecc::PrivateKey,
) {
    let mut op = AccountUpdateOperation {
        account,
        new_options: Some(fixture.account(account).unwrap().options.clone()),
        ..AccountUpdateOperation::default()
    };
    let options = op.new_options.as_mut().unwrap();
    options.votes.insert(witness_vote_id(fixture, witness));
    options.num_witness = options
        .votes
        .iter()
        .filter(|id| id.vote_type() == Some(VoteType::Witness))
        .count() as u16;
    fixture.trx.operations.push(Operation::AccountUpdate(op));
    fixture.sign(key);
    fixture.push_transaction().unwrap();
    fixture.trx_clear();
}

/// The feed keys of a bitasset's data, in map order.
fn feed_keys(bitasset_data: &AssetBitassetDataObject) -> Vec<AccountId> {
    bitasset_data.feeds.iter().map(|(id, _)| *id).collect()
}

/// The feed times of a bitasset's data, in map order.
fn feed_times(bitasset_data: &AssetBitassetDataObject) -> Vec<TimePointSec> {
    bitasset_data
        .feeds
        .iter()
        .map(|(_, (time, _))| *time)
        .collect()
}

/// The body of `smartcoin_tests/bsip36`, shared with [`bsip36_additional`] as
/// `INVOKE` shares it.
fn pass_bsip36(fixture: &mut DatabaseFixture) {
    // Create 12 accounts to be witnesses under our control
    actors!(
        *fixture, witness0, witness1, witness2, witness3, witness4, witness5, witness6, witness7,
        witness8, witness9, witness10, witness11
    );

    // Upgrade all accounts to LTM
    for id in [
        witness0.id,
        witness1.id,
        witness2.id,
        witness3.id,
        witness4.id,
        witness5.id,
        witness6.id,
        witness7.id,
        witness8.id,
        witness9.id,
        witness10.id,
        witness11.id,
    ] {
        fixture.upgrade_to_lifetime_member(id).unwrap();
    }

    // Create all the witnesses
    let witness0_witness_id = fixture
        .create_witness(witness0.id, &witness0.private_key)
        .unwrap();
    let witness1_witness_id = fixture
        .create_witness(witness1.id, &witness1.private_key)
        .unwrap();
    let witness2_witness_id = fixture
        .create_witness(witness2.id, &witness2.private_key)
        .unwrap();
    let witness3_witness_id = fixture
        .create_witness(witness3.id, &witness3.private_key)
        .unwrap();
    let witness4_witness_id = fixture
        .create_witness(witness4.id, &witness4.private_key)
        .unwrap();
    let witness5_witness_id = fixture
        .create_witness(witness5.id, &witness5.private_key)
        .unwrap();
    let witness6_witness_id = fixture
        .create_witness(witness6.id, &witness6.private_key)
        .unwrap();
    let witness7_witness_id = fixture
        .create_witness(witness7.id, &witness7.private_key)
        .unwrap();
    let witness8_witness_id = fixture
        .create_witness(witness8.id, &witness8.private_key)
        .unwrap();
    let witness9_witness_id = fixture
        .create_witness(witness9.id, &witness9.private_key)
        .unwrap();
    let witness10_witness_id = fixture
        .create_witness(witness10.id, &witness10.private_key)
        .unwrap();
    let witness11_witness_id = fixture
        .create_witness(witness11.id, &witness11.private_key)
        .unwrap();

    // The private keys of the first 11 witnesses
    let private_keys = [
        witness0.private_key.clone(),
        witness1.private_key.clone(),
        witness2.private_key.clone(),
        witness3.private_key.clone(),
        witness4.private_key.clone(),
        witness5.private_key.clone(),
        witness6.private_key.clone(),
        witness7.private_key.clone(),
        witness8.private_key.clone(),
        witness9.private_key.clone(),
        witness10.private_key.clone(),
    ];

    // The account/witness pairs of the first 11 witnesses, in account-id order
    let witness_map = [
        (witness0.id, witness0_witness_id),
        (witness1.id, witness1_witness_id),
        (witness2.id, witness2_witness_id),
        (witness3.id, witness3_witness_id),
        (witness4.id, witness4_witness_id),
        (witness5.id, witness5_witness_id),
        (witness6.id, witness6_witness_id),
        (witness7.id, witness7_witness_id),
        (witness8.id, witness8_witness_id),
        (witness9.id, witness9_witness_id),
        (witness10.id, witness10_witness_id),
    ];

    // Create the asset
    let bit_usd_id = create_bitasset_cpp_defaults(fixture, "USDBIT");

    // Update the asset to be fed by system witnesses
    {
        let asset_obj = fixture.asset(bit_usd_id).unwrap().clone();
        let mut op = AssetUpdateOperation {
            asset_to_update: bit_usd_id,
            issuer: asset_obj.issuer,
            new_options: asset_obj.options.clone(),
            ..AssetUpdateOperation::default()
        };
        op.new_options.flags &= protocol::types::permissions::IssuerPermissions::WITNESS_FED_ASSET;
        op.new_options.issuer_permissions &=
            protocol::types::permissions::IssuerPermissions::WITNESS_FED_ASSET;
        fixture.trx.operations.push(Operation::AssetUpdate(op));
        fixture.push_transaction().unwrap();
        fixture.generate_block();
        fixture.trx_clear();
    }

    // Check current default witnesses. The genesis lists 10 witness
    // candidates but the active set holds INITIAL_WITNESS_COUNT (9) of them,
    // so the C++ comment saying 10 is stale.
    let witnesses: Vec<_> = fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .copied()
        .collect();
    check_eq!(witnesses.len(), 9usize);
    for (i, witness) in witnesses.iter().take(9).enumerate() {
        check_eq!(witness.instance, (i + 1) as u64);
    }

    // We need to activate 11 witnesses by voting for each of them. Each
    // witness is voted with incremental stake so the last witness created has
    // the most votes.
    vote_for_committee_and_witnesses(fixture, 9, 11);

    for (c, (account, witness)) in witness_map.iter().enumerate() {
        // voting stake has a step of 100, so the 10 of
        // vote_for_committee_and_witnesses() does not affect the result
        let stake = 100 * (c as i64 + 1);
        fixture
            .transfer(AccountId::default(), *account, core(stake))
            .unwrap();
        add_witness_vote(fixture, *account, *witness, &private_keys[c]);
    }

    // Trigger the new witnesses
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // Check my witnesses are now in control of the system
    let witnesses: Vec<_> = fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .copied()
        .collect();
    check_eq!(witnesses.len(), 11usize);
    for (i, witness) in witnesses.iter().enumerate() {
        check_eq!(witness.instance, (11 + i) as u64);
    }

    // Adding 2 feeds with witnesses 0 and 1, checking if they get inserted
    let mut feed = PriceFeed::default();
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), core(5));
    publish_feed(fixture, bit_usd_id, witness0.id, &feed, None);

    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 1usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness0.id);

    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(2), core(5));
    publish_feed(fixture, bit_usd_id, witness1.id, &feed, None);

    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness0.id);
    check_eq!(feed_keys(&bitasset_data)[1], witness1.id);

    // Activate witness11 with voting stake: it kicks the witness with fewer
    // votes (witness0) out of the active list.
    fixture
        .transfer(AccountId::default(), witness11.id, core(1200))
        .unwrap();
    fixture.set_expiration();
    add_witness_vote(fixture, witness11.id, witness11_witness_id, &witness11.private_key);

    // Trigger the new witness
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // Check the active witness list now: witness0 is gone
    let witnesses: Vec<_> = fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .copied()
        .collect();
    check_eq!(witnesses[0].instance, 12u64);
    check_eq!(witnesses[1].instance, 13u64);
    check_eq!(witnesses[2].instance, 14u64);
    check_eq!(witnesses[3].instance, 15u64);
    check_eq!(witnesses[4].instance, 16u64);
    check_eq!(witnesses[5].instance, 17u64);
    check_eq!(witnesses[6].instance, 18u64);
    check_eq!(witnesses[7].instance, 19u64);
    check_eq!(witnesses[8].instance, 20u64);
    check_eq!(witnesses[9].instance, 21u64);
    check_eq!(witnesses[10].instance, 22u64);

    // witness0 has been removed but it was a feeder before: feeds persist in
    // the blockchain, which reproduces the issue.
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness0.id);

    // Feed persists after expiration
    let feed_lifetime = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .options
        .feed_lifetime_sec;
    let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + feed_lifetime + 1);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness0.id);

    // Other witnesses add more feeds
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(4), core(5));
    publish_feed(fixture, bit_usd_id, witness2.id, &feed, None);
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(3), core(5));
    publish_feed(fixture, bit_usd_id, witness3.id, &feed, None);

    // But the one from witness0 is never removed
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 4usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness0.id);
    // Feed from witness1 is also expired but never deleted
    let minimum_feeds = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .options
        .minimum_feeds;
    check_eq!(minimum_feeds, 1u8);
    check_eq!(feed_keys(&bitasset_data)[1], witness1.id);

    // Advancing into HF time
    fixture
        .generate_blocks_until(hardfork_core_518_time(), true, SKIP_ALL)
        .unwrap();
    // Advancing to next maint
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // All expired feeds are deleted
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 0usize);

    // witness1 starts feed producing again
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), core(5));
    publish_feed(fixture, bit_usd_id, witness1.id, &feed, None);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 1usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness1.id);

    // Generate blocks up to expiration; the feed is not deleted yet, that
    // needs the next maintenance time.
    let target = TimePointSec::new(feed_times(&bitasset_data)[0].sec_since_epoch() + feed_lifetime + 1);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();

    // Add another feed with witness2
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), core(5));
    publish_feed(fixture, bit_usd_id, witness2.id, &feed, None);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness1.id);
    check_eq!(feed_keys(&bitasset_data)[1], witness2.id);

    // Make the first feed expire
    let target = TimePointSec::new(feed_times(&bitasset_data)[0].sec_since_epoch() + feed_lifetime + 1);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // The feed from witness1 expires and is deleted; witness2's is on time.
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 1usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness2.id);

    // Expire everything
    let target = TimePointSec::new(feed_times(&bitasset_data)[0].sec_since_epoch() + feed_lifetime + 1);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 0usize);

    // Add a new feed with witness1
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), core(5));
    publish_feed(fixture, bit_usd_id, witness1.id, &feed, None);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 1usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness1.id);

    // Reactivate witness0
    fixture
        .transfer(AccountId::default(), witness0.id, core(1000))
        .unwrap();
    fixture.set_expiration();
    add_witness_vote(fixture, witness0.id, witness0_witness_id, &witness0.private_key);

    // This deactivates witness1, the one with fewer votes
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // Checking
    let witnesses: Vec<_> = fixture
        .db
        .get_global_properties()
        .active_witnesses
        .iter()
        .copied()
        .collect();
    check_eq!(witnesses[0].instance, 11u64);
    check_eq!(witnesses[1].instance, 13u64);
    check_eq!(witnesses[2].instance, 14u64);
    check_eq!(witnesses[3].instance, 15u64);
    check_eq!(witnesses[4].instance, 16u64);
    check_eq!(witnesses[5].instance, 17u64);
    check_eq!(witnesses[6].instance, 18u64);
    check_eq!(witnesses[7].instance, 19u64);
    check_eq!(witnesses[8].instance, 20u64);
    check_eq!(witnesses[9].instance, 21u64);
    check_eq!(witnesses[10].instance, 22u64);

    // The feed from witness1 is still here: the witness is no longer a
    // producer, but the feed is not yet expired. (The C++ reads its earlier
    // copy of the object here, and so does the port.)
    check_eq!(bitasset_data.feeds.len(), 1usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness1.id);

    // Make the feed from witness1 expire
    let target = TimePointSec::new(feed_times(&bitasset_data)[0].sec_since_epoch() + feed_lifetime + 1);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 0usize);
}

/// `smartcoin_tests/bsip36`.
#[test]
fn bsip36() {
    let mut fixture = fixture_for("bsip36", "smartcoin_tests");
    pass_bsip36(&mut fixture);
}

/// `smartcoin_tests/bsip36_update_feed_producers`: for an MPA fed by explicit
/// feed producers, adding and removing producers maintains the feed set.
#[test]
fn bsip36_update_feed_producers() {
    let mut fixture = fixture_for("bsip36_update_feed_producers", "smartcoin_tests");
    actors!(fixture, sam, alice, paul, bob);

    // Create the asset
    let bit_usd_id = create_bitasset_cpp_defaults(&mut fixture, "USDBIT");

    // Update asset issuer
    {
        let asset_obj = fixture.asset(bit_usd_id).unwrap().clone();
        let mut op = AssetUpdateOperation {
            asset_to_update: bit_usd_id,
            issuer: asset_obj.issuer,
            new_issuer: Some(bob.id),
            new_options: asset_obj.options.clone(),
            ..AssetUpdateOperation::default()
        };
        op.new_options.flags &= !protocol::types::permissions::IssuerPermissions::WITNESS_FED_ASSET;
        fixture.trx.operations.push(Operation::AssetUpdate(op));
        fixture.push_transaction().unwrap();
        fixture.generate_block();
        fixture.trx_clear();
    }

    // Add 3 feed producers for the asset
    update_feed_producers(&mut fixture, bit_usd_id, &[sam.id, alice.id, paul.id]);
    fixture.generate_block();
    fixture.trx_clear();

    // BitShares creates entries in the feed field after feed producers are
    // added
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 3usize);
    let keys = feed_keys(&bitasset_data);
    check_eq!(keys[0], sam.id);
    check_eq!(keys[1], alice.id);
    check_eq!(keys[2], paul.id);

    // Removing a feed producer
    update_feed_producers(&mut fixture, bit_usd_id, &[alice.id, paul.id]);
    fixture.generate_block();
    fixture.trx_clear();

    // The feed for the removed producer is removed
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    let keys = feed_keys(&bitasset_data);
    check_eq!(keys[0], alice.id);
    check_eq!(keys[1], paul.id);

    // Feeds persist after expiration
    let feed_lifetime = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .options
        .feed_lifetime_sec;
    let target = TimePointSec::new(fixture.head_block_time().sec_since_epoch() + feed_lifetime + 1);
    fixture.generate_blocks_until(target, true, SKIP_ALL).unwrap();
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    let keys = feed_keys(&bitasset_data);
    check_eq!(keys[0], alice.id);
    check_eq!(keys[1], paul.id);

    // Advancing into HF time
    fixture
        .generate_blocks_until(hardfork_core_518_time(), true, SKIP_ALL)
        .unwrap();
    // Advancing to next maintenance
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();

    // Expired feeds persist, no changes
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    let keys = feed_keys(&bitasset_data);
    check_eq!(keys[0], alice.id);
    check_eq!(keys[1], paul.id);
}

/// `smartcoin_tests/bsip36_additional`: the feeds of several witnesses expire
/// one at a time after the bsip36 state.
#[test]
fn bsip36_additional() {
    let mut fixture = fixture_for("bsip36_additional", "smartcoin_tests");
    pass_bsip36(&mut fixture);

    // Get the stuff needed from the invoked test
    let bit_usd_id = fixture.get_asset("USDBIT").unwrap();
    let core_id = AssetId::default();
    let witness5_id = fixture.get_account("witness5").unwrap();
    let witness6_id = fixture.get_account("witness6").unwrap();
    let witness7_id = fixture.get_account("witness7").unwrap();
    let witness8_id = fixture.get_account("witness8").unwrap();
    let witness9_id = fixture.get_account("witness9").unwrap();
    let witness10_id = fixture.get_account("witness10").unwrap();

    fixture.set_expiration();

    // Change the feed lifetime to 5 days (maintenance is every day)
    {
        let op = AssetUpdateBitassetOperation {
            asset_to_update: bit_usd_id,
            issuer: fixture.asset(bit_usd_id).unwrap().issuer,
            new_options: {
                let mut options = fixture
                    .asset(bit_usd_id)
                    .unwrap()
                    .bitasset_data(&fixture.db)
                    .unwrap()
                    .options
                    .clone();
                options.minimum_feeds = 3;
                options.feed_lifetime_sec = 86400 * 5;
                options
            },
            ..AssetUpdateBitassetOperation::default()
        };
        fixture.trx.operations.push(Operation::AssetUpdateBitasset(op));
        fixture.push_transaction().unwrap();
        fixture.generate_block();
        fixture.trx_clear();
    }

    let mut feed = PriceFeed::default();
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), fixture.asset(core_id).unwrap().amount(5));
    publish_feed(&mut fixture, bit_usd_id, witness5_id, &feed, None);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 1usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);

    let mut step = |fixture: &mut DatabaseFixture, witness: AccountId| {
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
        feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), fixture.asset(core_id).unwrap().amount(5));
        publish_feed(fixture, bit_usd_id, witness, &feed, None);
    };
    step(&mut fixture, witness6_id);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness6_id);

    step(&mut fixture, witness7_id);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 3usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness6_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness7_id);

    step(&mut fixture, witness8_id);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 4usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness6_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness7_id);
    check_eq!(feed_keys(&bitasset_data)[3], witness8_id);

    step(&mut fixture, witness9_id);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 5usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness6_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness7_id);
    check_eq!(feed_keys(&bitasset_data)[3], witness8_id);
    check_eq!(feed_keys(&bitasset_data)[4], witness9_id);

    step(&mut fixture, witness10_id);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 6usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness6_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness7_id);
    check_eq!(feed_keys(&bitasset_data)[3], witness8_id);
    check_eq!(feed_keys(&bitasset_data)[4], witness9_id);
    check_eq!(feed_keys(&bitasset_data)[5], witness10_id);

    // Make the older feed expire
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();

    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 5usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness6_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness7_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness8_id);
    check_eq!(feed_keys(&bitasset_data)[3], witness9_id);
    check_eq!(feed_keys(&bitasset_data)[4], witness10_id);

    // Make the older 2 feeds expire
    for _ in 0..2 {
        let next_maintenance = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance, true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();
    }

    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 3usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness8_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness9_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness10_id);

    // witness5 adds a new feed; feeds are sorted by witness id, not feed time
    feed.settlement_price = price(fixture.asset(bit_usd_id).unwrap().amount(1), fixture.asset(core_id).unwrap().amount(5));
    publish_feed(&mut fixture, bit_usd_id, witness5_id, &feed, None);
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 4usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness8_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness9_id);
    check_eq!(feed_keys(&bitasset_data)[3], witness10_id);

    // Another feed expires
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 3usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    check_eq!(feed_keys(&bitasset_data)[1], witness9_id);
    check_eq!(feed_keys(&bitasset_data)[2], witness10_id);

    // Another feed expires
    let next_maintenance = fixture
        .db
        .get_dynamic_global_properties()
        .next_maintenance_time;
    fixture
        .generate_blocks_until(next_maintenance, true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    let bitasset_data = fixture
        .asset(bit_usd_id)
        .unwrap()
        .bitasset_data(&fixture.db)
        .unwrap()
        .clone();
    check_eq!(bitasset_data.feeds.len(), 2usize);
    check_eq!(feed_keys(&bitasset_data)[0], witness5_id);
    // The C++ reads `itr[2]` of a two-element flat_map (out of bounds); the
    // intended check is that the last feed is witness10's.
    check_eq!(feed_keys(&bitasset_data)[1], witness10_id);

    // and so on
}
