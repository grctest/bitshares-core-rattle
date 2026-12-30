//! Port of `tests/tests/asset_tests.cpp`.
//!
//! The suite is not a fixture suite in the C++; the single case only builds an
//! `asset_object` value and formats amounts with its precision.

use chain_core::asset::AssetObject;
use parity_vectors::check_eq;

/// `asset_tests/asset_to_from_string`.
///
/// The C++ name says "from string" but the case only checks
/// `asset_object::amount_to_string`, for precisions 0 to 18 and positive and
/// negative amounts, so that is what is ported.
#[test]
fn asset_to_from_string() {
    let positive_results: [&str; 19] = [
        "12345",
        "1234.5",
        "123.45",
        "12.345",
        "1.2345",
        "0.12345",
        "0.012345",
        "0.0012345",
        "0.00012345",
        "0.000012345",
        "0.0000012345",
        "0.00000012345",
        "0.000000012345",
        "0.0000000012345",
        "0.00000000012345",
        "0.000000000012345",
        "0.0000000000012345",
        "0.00000000000012345",
        "0.000000000000012345",
    ];
    let negative_results: Vec<String> = positive_results
        .iter()
        .map(|positive| format!("-{positive}"))
        .collect();

    let mut test_obj = AssetObject::default();
    let amt12345: i64 = 12345;
    for i in 0..19 {
        test_obj.precision = i as u8;
        check_eq!(test_obj.amount_to_string(amt12345), positive_results[i]);
    }
    for i in 0..19 {
        test_obj.precision = i as u8;
        check_eq!(test_obj.amount_to_string(-amt12345), negative_results[i]);
    }
}

/// `fee_tests/account_create_fee_scaling`: the account create fee scales by
/// 16 per `accounts_per_fee_scale` registrations and resets at maintenance.
#[test]
fn account_create_fee_scaling() {
    use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
    use parity_vectors::keys;
    use protocol::asset::fee_schedule::{FeeParam, FeeSchedule};
    use protocol::auth::account::AccountCreateFeeParams;

    let mut fixture = DatabaseFixture::for_test("account_create_fee_scaling", "fee_tests");
    let accounts_per_scale =
        u32::from(fixture.db.get_global_properties().parameters.accounts_per_fee_scale);
    let mut fees = FeeSchedule::get_default();
    let mut params = fees.get::<AccountCreateFeeParams>().unwrap().clone();
    params.basic_fee = 1;
    fixture.change_fees(&[params.wrap()], None).unwrap();

    let key = keys::public_key_of(&keys::generate_private_key("shill"));
    // The fee is paid by the registrar, so it must be on the operation.
    let create = |fixture: &mut DatabaseFixture, name: &str| {
        let op = fixture.make_account(name, key.clone());
        fixture.trx.operations = vec![protocol::core::operations::Operation::AccountCreate(op)];
        fixture.set_fees();
        fixture.set_expiration();
        fixture.push_transaction().unwrap();
        fixture.trx_clear();
    };
    let current = |fixture: &DatabaseFixture| -> u64 {
        fixture
            .db
            .get_global_properties()
            .parameters
            .get_current_fees()
            .get::<AccountCreateFeeParams>()
            .unwrap()
            .basic_fee
    };

    let registered = fixture
        .db
        .get_dynamic_global_properties()
        .accounts_registered_this_interval;
    for i in registered..accounts_per_scale {
        assert_eq!(current(&fixture), 1);
        create(&mut fixture, &format!("shill{i}"));
    }
    for i in 0..accounts_per_scale {
        assert_eq!(current(&fixture), 16);
        create(&mut fixture, &format!("moreshills{i}"));
    }
    for i in 0..accounts_per_scale {
        assert_eq!(current(&fixture), 256);
        create(&mut fixture, &format!("moarshills{i}"));
    }
    assert_eq!(current(&fixture), 4096);

    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    assert_eq!(current(&fixture), 1);
}
