//! Port of `tests/tests/bsip86_tests.cpp` (BSIP 86: market fee sharing).
//!
//! The C++ `hardfork_time_test` is also invoked from `fee_sharing_test` with
//! `INVOKE`, which runs the case body on the same fixture instance. The port
//! factors that body into [`pass_bsip86_hardfork`], which both tests call.

use parity_vectors::database_fixture::{AdditionalAssetOptions, DatabaseFixture, SKIP_ALL};
use parity_vectors::{actors, check_eq, require_throw};
use protocol::asset::asset::{Asset, Price};
use protocol::core::base::{OperationResult, TimePointSec};
use protocol::core::operations::{OpWrapper, Operation};
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::ops::governance::CommitteeMemberUpdateGlobalParametersOperation;
use protocol::types::config::TEMP_ACCOUNT;
use protocol::types::ids::{AccountId, AssetId, ProposalId};
use protocol::types::permissions::IssuerPermissions;

use chain_core::asset::AssetDynamicDataObject;
use chain_core::hardfork::hardfork_bsip_86_time;
use chain_core::proposal::ProposalObject;

use crate::helpers::{create_sell_order, get_market_fee_reward};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn usd(amount: i64) -> Asset {
    Asset::new(amount, AssetId::new(1).unwrap())
}

/// The body of `hardfork_time_test`: before the hard fork the parameter can
/// not be set; after it, only a value up to 30% is accepted, and an accepted
/// proposal changes it at maintenance.
fn pass_bsip86_hardfork(fixture: &mut DatabaseFixture) {
    {
        // The network fee percent is 0 by default
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            0
        );

        // Try to set new committee parameter before hardfork
        let mut cop = ProposalCreateOperation::committee_proposal(
            &fixture.db.get_global_properties().parameters,
            fixture.db.head_block_time(),
        );
        cop.fee_paying_account = TEMP_ACCOUNT;
        cop.expiration_time = TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch()
                + cop.review_period_seconds.unwrap()
                + 10,
        );
        let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
        cmuop
            .new_parameters
            .extensions
            .value
            .market_fee_network_percent = Some(1);
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        fixture
            .trx
            .operations
            .push(Operation::ProposalCreate(cop.clone()));

        // It should fail
        require_throw!(fixture.push_transaction());
        fixture.trx_clear();

        // The percent should still be 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            0
        );
    }

    // Pass the hardfork
    fixture
        .generate_blocks_until(hardfork_bsip_86_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    {
        // The network fee percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            0
        );

        // Try to set new committee parameter after hardfork
        let mut cop = ProposalCreateOperation::committee_proposal(
            &fixture.db.get_global_properties().parameters,
            fixture.db.head_block_time(),
        );
        cop.fee_paying_account = TEMP_ACCOUNT;
        cop.expiration_time = TimePointSec::new(
            fixture.db.head_block_time().sec_since_epoch()
                + cop.review_period_seconds.unwrap()
                + 10,
        );
        let mut cmuop = CommitteeMemberUpdateGlobalParametersOperation::default();
        // 30.01%
        cmuop
            .new_parameters
            .extensions
            .value
            .market_fee_network_percent = Some(3001);
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop.clone()),
        });
        fixture
            .trx
            .operations
            .push(Operation::ProposalCreate(cop.clone()));

        // Should fail since the value is too big
        require_throw!(fixture.push_transaction());
        // The network fee percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            0
        );

        fixture.trx.operations.clear();
        cop.proposed_ops.clear();
        // 11.23%
        cmuop
            .new_parameters
            .extensions
            .value
            .market_fee_network_percent = Some(1123);
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        fixture.trx.operations.push(Operation::ProposalCreate(cop));

        // Should succeed
        let ptx = fixture.push_transaction().unwrap();
        fixture.trx.operations.clear();
        let OperationResult::ObjectId(prop_object) = ptx.operation_results[0] else {
            panic!("proposal create did not return an object id");
        };
        let prop_id = ProposalId::from_object_id(prop_object).unwrap();

        // The network fee percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            0
        );

        // Approve the proposal
        let mut uop = ProposalUpdateOperation {
            fee_paying_account: TEMP_ACCOUNT,
            ..ProposalUpdateOperation::default()
        };
        for name in [
            "init0", "init1", "init2", "init3", "init4", "init5", "init6", "init7",
        ] {
            uop.active_approvals_to_add
                .insert(fixture.get_account(name).unwrap());
        }
        fixture.trx.operations.push(Operation::ProposalUpdate(uop));
        fixture.push_transaction().unwrap();

        // The network fee percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            0
        );

        let expiration_time = fixture
            .db
            .get::<ProposalObject>(prop_id.to_object_id())
            .unwrap()
            .expiration_time;
        fixture
            .generate_blocks_until(
                TimePointSec::new(expiration_time.sec_since_epoch() + 5),
                true,
                SKIP_ALL,
            )
            .unwrap();
        let next_maintenance_time = fixture
            .db
            .get_dynamic_global_properties()
            .next_maintenance_time;
        fixture
            .generate_blocks_until(next_maintenance_time, true, SKIP_ALL)
            .unwrap();
        fixture.generate_block();

        // The network fee percent should have changed
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_market_fee_network_percent(),
            1123
        );
    }
    fixture.trx_clear();
}

/// `bsip86_tests/hardfork_time_test`.
#[test]
fn hardfork_time_test() {
    let mut fixture = fixture_for("hardfork_time_test", "bsip86_tests");
    pass_bsip86_hardfork(&mut fixture);
}

/// `bsip86_tests/fee_sharing_test`.
#[test]
fn fee_sharing_test() {
    let mut fixture = fixture_for("fee_sharing_test", "bsip86_tests");
    actors!(fixture, alice, bob);

    let market_fee_percent = 100u16; // 1%
    let cer = Price::new(usd(1), core(1));

    let alicecoin = fixture
        .create_user_issued_asset_with(
            "ALICECOIN",
            alice.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            cer,
            4,
            market_fee_percent,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    let aliceusd = fixture
        .create_user_issued_asset_with(
            "ALICEUSD",
            alice.id,
            0,
            Price::new(usd(1), core(1)),
            2,
            0,
            AdditionalAssetOptions::default(),
        )
        .unwrap();

    // prepare users' balance
    fixture
        .issue_uia(alice.id, Asset::new(20_000_000, aliceusd))
        .unwrap();
    fixture
        .issue_uia(bob.id, Asset::new(10_000_000, alicecoin))
        .unwrap();
    fixture
        .transfer(AccountId::default(), alice.id, core(10_000_000))
        .unwrap();
    fixture
        .transfer(AccountId::default(), bob.id, core(10_000_000))
        .unwrap();

    // match and fill orders
    create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(200_000, aliceusd),
        Asset::new(100_000, alicecoin),
        parity_vectors::database_fixture::maximum_time(),
        Price::unit_price(AssetId::default()),
    );
    create_sell_order(
        &mut fixture,
        bob.id,
        Asset::new(100_000, alicecoin),
        Asset::new(200_000, aliceusd),
        parity_vectors::database_fixture::maximum_time(),
        Price::unit_price(AssetId::default()),
    );

    // check fee sharing
    check_eq!(
        get_market_fee_reward(&fixture, AccountId::default(), alicecoin),
        0
    );
    check_eq!(
        get_market_fee_reward(&fixture, AccountId::default(), aliceusd),
        0
    );

    // check issuer fees
    check_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(
                fixture
                    .asset(alicecoin)
                    .unwrap()
                    .dynamic_asset_data_id
                    .to_object_id()
            )
            .unwrap()
            .accumulated_fees,
        1000
    );
    check_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(
                fixture
                    .asset(aliceusd)
                    .unwrap()
                    .dynamic_asset_data_id
                    .to_object_id()
            )
            .unwrap()
            .accumulated_fees,
        0
    );

    // pass the hard fork
    pass_bsip86_hardfork(&mut fixture);
    fixture.set_expiration();

    // match and fill orders again
    create_sell_order(
        &mut fixture,
        alice.id,
        Asset::new(200_000, aliceusd),
        Asset::new(100_000, alicecoin),
        parity_vectors::database_fixture::maximum_time(),
        Price::unit_price(AssetId::default()),
    );
    create_sell_order(
        &mut fixture,
        bob.id,
        Asset::new(100_000, alicecoin),
        Asset::new(200_000, aliceusd),
        parity_vectors::database_fixture::maximum_time(),
        Price::unit_price(AssetId::default()),
    );

    // check fee sharing
    // 1000*11.23%
    check_eq!(
        get_market_fee_reward(&fixture, AccountId::default(), alicecoin),
        112
    );
    check_eq!(
        get_market_fee_reward(&fixture, AccountId::default(), aliceusd),
        0
    );

    // check issuer fees
    // 1000+1000-112
    check_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(
                fixture
                    .asset(alicecoin)
                    .unwrap()
                    .dynamic_asset_data_id
                    .to_object_id()
            )
            .unwrap()
            .accumulated_fees,
        1888
    );
    check_eq!(
        fixture
            .db
            .get::<AssetDynamicDataObject>(
                fixture
                    .asset(aliceusd)
                    .unwrap()
                    .dynamic_asset_data_id
                    .to_object_id()
            )
            .unwrap()
            .accumulated_fees,
        0
    );
}
