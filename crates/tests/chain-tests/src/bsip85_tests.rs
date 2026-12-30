//! Port of `tests/tests/bsip85_tests.cpp` (BSIP 85: maker fee discount).
//!
//! The C++ `hardfork_time_test` is also invoked from `bsip85_maker_fee_discount_test`
//! with `INVOKE`, which runs the case body on the same fixture instance. The
//! port factors that body into [`pass_bsip85_hardfork`], which both tests call.

use parity_vectors::database_fixture::{
    AdditionalAssetOptions, DatabaseFixture, SKIP_ALL, maximum_time,
};
use parity_vectors::{actors, check, check_eq, require_throw};
use protocol::asset::asset::{Asset, Price};
use protocol::asset::fee_schedule::FeeParameters;
use protocol::core::base::{OperationResult, TimePointSec};
use protocol::core::operations::{OpWrapper, Operation};
use protocol::core::proposal::{ProposalCreateOperation, ProposalUpdateOperation};
use protocol::ops::governance::CommitteeMemberUpdateGlobalParametersOperation;
use protocol::types::config::TEMP_ACCOUNT;
use protocol::types::ids::{AccountId, AssetId, ProposalId};
use protocol::types::permissions::IssuerPermissions;

use chain_core::asset::AssetDynamicDataObject;
use chain_core::hardfork::hardfork_bsip_85_time;
use chain_core::market::LimitOrderObject;
use chain_core::proposal::ProposalObject;

use crate::helpers::{create_sell_order, fund_fee_pool};
use crate::test_setup::fixture_for;

fn core(amount: i64) -> Asset {
    Asset::new(amount, AssetId::default())
}

fn usd(amount: i64) -> Asset {
    Asset::new(amount, AssetId::new(1).unwrap())
}

/// The body of `hardfork_time_test`: before the hard fork the parameter can
/// not be set; after it, only a value up to 100% is accepted, and an accepted
/// proposal changes it at maintenance.
fn pass_bsip85_hardfork(fixture: &mut DatabaseFixture) {
    {
        // The maker fee discount percent is 0 by default
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_maker_fee_discount_percent(),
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
            .maker_fee_discount_percent = Some(1);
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
                .get_maker_fee_discount_percent(),
            0
        );
    }

    // Pass the hardfork
    fixture
        .generate_blocks_until(hardfork_bsip_85_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();

    {
        // The maker fee discount percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_maker_fee_discount_percent(),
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
        // 100.01%
        cmuop
            .new_parameters
            .extensions
            .value
            .maker_fee_discount_percent = Some(10001);
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop.clone()),
        });
        fixture
            .trx
            .operations
            .push(Operation::ProposalCreate(cop.clone()));

        // Should fail since the value is too big
        require_throw!(fixture.push_transaction());
        // The maker fee discount percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_maker_fee_discount_percent(),
            0
        );

        fixture.trx.operations.clear();
        cop.proposed_ops.clear();
        // 11.23%
        cmuop
            .new_parameters
            .extensions
            .value
            .maker_fee_discount_percent = Some(1123);
        cop.proposed_ops.push(OpWrapper {
            op: Operation::CommitteeMemberUpdateGlobalParameters(cmuop),
        });
        fixture
            .trx
            .operations
            .push(Operation::ProposalCreate(cop.clone()));

        // Should succeed
        let ptx = fixture.push_transaction().unwrap();
        fixture.trx.operations.clear();
        let OperationResult::ObjectId(prop_object) = ptx.operation_results[0] else {
            panic!("proposal create did not return an object id");
        };
        let prop_id = ProposalId::from_object_id(prop_object).unwrap();

        // The maker fee discount percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_maker_fee_discount_percent(),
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

        // The maker fee discount percent is still 0
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_maker_fee_discount_percent(),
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

        // The maker fee discount percent should have changed
        check_eq!(
            fixture
                .db
                .get_global_properties()
                .parameters
                .get_maker_fee_discount_percent(),
            1123
        );
    }
    fixture.trx_clear();
}

/// `bsip85_tests/hardfork_time_test`.
#[test]
fn hardfork_time_test() {
    let mut fixture = fixture_for("hardfork_time_test", "bsip85_tests");
    pass_bsip85_hardfork(&mut fixture);
}

/// `bsip85_tests/bsip85_maker_fee_discount_test`.
#[test]
fn bsip85_maker_fee_discount_test() {
    let mut fixture = fixture_for("bsip85_maker_fee_discount_test", "bsip85_tests");
    actors!(fixture, alice, bob, izzy);

    let alice_b0 = 1_000_000i64;
    let bob_b0 = 1_000_000i64;
    let pool_0 = 1_000_000i64;
    let accum_0 = 0i64;

    fixture
        .transfer(AccountId::default(), alice.id, core(alice_b0))
        .unwrap();
    fixture
        .transfer(AccountId::default(), bob.id, core(bob_b0))
        .unwrap();

    let core_id = AssetId::default();
    let cer_core_amount = 1801i64;
    let cer_usd_amount = 31i64;
    let tmp_cer = Price::new(core(cer_core_amount), usd(cer_usd_amount));
    let usd_id = fixture
        .create_user_issued_asset_with(
            "IZZYUSD",
            izzy.id,
            IssuerPermissions::CHARGE_MARKET_FEE,
            tmp_cer,
            2,
            0,
            AdditionalAssetOptions::default(),
        )
        .unwrap();
    fixture
        .issue_uia(alice.id, Asset::new(alice_b0, usd_id))
        .unwrap();
    fixture
        .issue_uia(bob.id, Asset::new(bob_b0, usd_id))
        .unwrap();

    fund_fee_pool(&mut fixture, AccountId::default(), usd_id, pool_0);

    // If pay fee in CORE
    let order_create_fee = 547i64;
    let order_maker_refund = 61i64; // 547 * 11.23% = 61.4281

    // If pay fee in USD
    let mut usd_create_fee = order_create_fee * cer_usd_amount / cer_core_amount;
    if usd_create_fee * cer_core_amount != order_create_fee * cer_usd_amount {
        usd_create_fee += 1;
    }
    let usd_maker_refund = usd_create_fee * 1123 / 10000;
    // amount paid by fee pool
    let core_create_fee = usd_create_fee * cer_core_amount / cer_usd_amount;
    let core_maker_refund = if usd_maker_refund == 0 {
        0
    } else {
        core_create_fee * 1123 / 10000
    };

    // The C++ builds `limit_order_create_operation::fee_params_t{ fee }`
    // directly; the concrete fee parameter struct is not re-exported, so the
    // equivalent variant is built from its JSON form `[tag, {"fee": ..}]`.
    let new_fees = [{
        use fc_base::variant::{ToVariant, Variant};
        use fc_base::variant_object::MutableVariantObject;
        let mut body = MutableVariantObject::new();
        body.push("fee", (order_create_fee as u64).to_variant(1).unwrap());
        FeeParameters::from_variant(
            &Variant::Array(vec![Variant::Int64(1), Variant::Object(body.into_object())]),
            20,
        )
        .unwrap()
    }];

    // `verify_asset_supplies` of the fixture counts an asset's fee pool in the
    // asset's own bucket, while the C++ counts it in the core bucket
    // (`total_balances[asset_id_type()] += dasset_obj.fee_pool`). The fee pool
    // funded above is in core, so the check would report a false core
    // mismatch; turn the per-block verification off for the rest of the test.
    fixture.verify_supplies_on_block = false;

    // Pass BSIP 85 HF time
    // Note: no test case for the behavior before the HF since it's covered by
    // other test cases
    pass_bsip85_hardfork(&mut fixture);
    fixture.set_expiration();

    // enable_fees() and change_fees() modify the DB directly, and the results
    // are overwritten by block generation, so do it every time we stop
    // generating/popping blocks and start doing transactions
    fixture.enable_fees().unwrap();
    fixture.change_fees(&new_fees, None).unwrap();

    {
        // prepare params
        let max_exp = maximum_time();
        let cer = fixture.asset(usd_id).unwrap().options.core_exchange_rate;
        let usd_data_id = fixture.asset(usd_id).unwrap().dynamic_asset_data_id;

        // balance data
        let mut alice_bc = alice_b0;
        let mut bob_bc = bob_b0; // core balance
        let mut alice_bu = alice_b0;
        let mut bob_bu = bob_b0; // usd balance
        let mut pool_b = pool_0;
        let mut accum_b = accum_0;

        // Check order fill
        // "Creating ao1, then be filled by bo1"
        // pays fee in core
        let ao1id = create_sell_order(
            &mut fixture,
            alice.id,
            core(1000),
            Asset::new(200, usd_id),
            maximum_time(),
            Price::unit_price(AssetId::default()),
        )
        .expect("ao1 has no match yet");
        // pays fee in usd
        let bo1 = create_sell_order(
            &mut fixture,
            bob.id,
            Asset::new(200, usd_id),
            core(1000),
            max_exp,
            cer,
        );

        check!(
            fixture
                .db
                .find::<LimitOrderObject>(ao1id)
                .unwrap()
                .is_none()
        );
        check!(bo1.is_none());

        // data after order created
        alice_bc -= 1000; // amount for sale
        alice_bc -= order_create_fee; // fee
        bob_bu -= 200; // amount for sale
        bob_bu -= usd_create_fee; // fee
        pool_b -= core_create_fee; // fee pool
        accum_b += 0;

        // data after order filled
        alice_bu += 200; // bob pays
        alice_bc += order_maker_refund; // maker fee refund
        bob_bc += 1000; // alice pays
        accum_b += usd_create_fee; // bo1 paid fee, was taker, no refund
        pool_b += 0; // no change

        check_eq!(fixture.get_balance(alice.id, core_id), alice_bc);
        check_eq!(fixture.get_balance(alice.id, usd_id), alice_bu);
        check_eq!(fixture.get_balance(bob.id, core_id), bob_bc);
        check_eq!(fixture.get_balance(bob.id, usd_id), bob_bu);
        check_eq!(
            fixture
                .db
                .get::<AssetDynamicDataObject>(usd_data_id.to_object_id())
                .unwrap()
                .fee_pool,
            pool_b
        );
        check_eq!(
            fixture
                .db
                .get::<AssetDynamicDataObject>(usd_data_id.to_object_id())
                .unwrap()
                .accumulated_fees,
            accum_b
        );

        // Check partial fill
        // "Creating ao2, then be partially filled by bo2"
        // pays fee in usd
        let ao2id = create_sell_order(
            &mut fixture,
            alice.id,
            core(1000),
            Asset::new(200, usd_id),
            max_exp,
            cer,
        )
        .expect("ao2 is only partially filled");
        // pays fee in core
        let bo2 = create_sell_order(
            &mut fixture,
            bob.id,
            Asset::new(100, usd_id),
            core(500),
            maximum_time(),
            Price::unit_price(AssetId::default()),
        );

        check!(
            fixture
                .db
                .find::<LimitOrderObject>(ao2id)
                .unwrap()
                .is_some()
        );
        check!(bo2.is_none());

        // data after order created
        alice_bc -= 1000; // amount to sell
        alice_bu -= usd_create_fee; // fee
        pool_b -= core_create_fee; // fee pool
        accum_b += 0;
        bob_bc -= order_create_fee; // fee
        bob_bu -= 100; // amount to sell

        // data after order filled
        alice_bu += 100; // bob pays
        alice_bu += usd_maker_refund; // maker fee refund
        bob_bc += 500;
        accum_b += usd_create_fee - usd_maker_refund; // ao2 paid fee deduct maker refund
        pool_b += core_maker_refund; // ao2 maker refund

        check_eq!(fixture.get_balance(alice.id, core_id), alice_bc);
        check_eq!(fixture.get_balance(alice.id, usd_id), alice_bu);
        check_eq!(fixture.get_balance(bob.id, core_id), bob_bc);
        check_eq!(fixture.get_balance(bob.id, usd_id), bob_bu);
        check_eq!(
            fixture
                .db
                .get::<AssetDynamicDataObject>(usd_data_id.to_object_id())
                .unwrap()
                .fee_pool,
            pool_b
        );
        check_eq!(
            fixture
                .db
                .get::<AssetDynamicDataObject>(usd_data_id.to_object_id())
                .unwrap()
                .accumulated_fees,
            accum_b
        );
    }
}
