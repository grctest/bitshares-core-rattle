//! Port of `tests/tests/pob_tests.cpp`.

use chain_core::database::Database;
use chain_core::helpers::TimePointSec;
use chain_core::prelude::ObjectIdType;
use chain_core::ticket::{TicketIndex, TicketObject, TicketStatus, TicketType as ObjectTicketType};
use parity_vectors::database_fixture::{DatabaseFixture, SKIP_ALL};
use protocol::core::operations::Operation;
use protocol::ops::misc::{TicketType, TicketUpdateOperation};
use protocol::types::ids::AccountId;

use crate::voting_tests::create_ticket;

/// `update_ticket(ticket, target_type, amount)` of the C++ fixture, with the
/// error kept.
pub fn try_update_ticket(
    fixture: &mut DatabaseFixture,
    ticket: ObjectIdType,
    account: AccountId,
    target_type: TicketType,
    amount: Option<i64>,
) -> Result<(), chain_core::database::ChainError> {
    let op = TicketUpdateOperation {
        ticket: protocol::types::ids::TicketId::from_object_id(ticket).unwrap(),
        account,
        target_type: fc_io::varint::UnsignedInt(target_type.value()),
        amount_for_new_target: amount.map(|value| {
            protocol::asset::asset::Asset::new(value, protocol::types::ids::AssetId::default())
        }),
        ..TicketUpdateOperation::default()
    };
    fixture
        .push_operation(Operation::TicketUpdate(op))
        .map(|_| ())
}

/// The first part of `pob_tests/one_lock_720_ticket_if_blocks_missed`.
#[test]
fn one_lock_720_ticket_if_blocks_missed() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("one_lock_720_ticket_if_blocks_missed", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    sam_balance -= 100;
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // Cannot update without changing the target type.
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, amount).is_err());
    }

    // 800 days later.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 800 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 8);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, amount).is_err());
    }
    let _ = TicketIndex::default;
    let _ = Database::SKIP_NOTHING;
}

/// The first part of `pob_tests/one_lock_forever_ticket`: a forever lock stays
/// liquid and charging for two weeks, and cannot be updated in place.
#[test]
fn one_lock_forever_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("one_lock_forever_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::LockForever, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    sam_balance -= 100;
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen days later: no change.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }
    // One more day (fifteen in all): the ticket is upgraded, still charging.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 2);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen more days: no change (still the 180-day lock, value 200).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.value, 100 * 2);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // One more day: the 360-day lock, value 400.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 4);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen more days: no change (still the 360-day lock, value 400).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.value, 100 * 4);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // One more day: the 720-day lock, value 800.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 8);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen more days: no change (still the 720-day lock, value 800).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.value, 100 * 8);

    // One more day: the target is reached, and the ticket withdraws.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 8);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // No longer updatable.
    for (target, amount) in [
        (TicketType::LockForever, None),
        (TicketType::LockForever, Some(1)),
        (TicketType::LockForever, Some(100)),
        (TicketType::Lock720Days, None),
        (TicketType::Lock720Days, Some(1)),
        (TicketType::Lock360Days, None),
        (TicketType::Lock360Days, Some(1)),
        (TicketType::Lock180Days, None),
        (TicketType::Lock180Days, Some(1)),
        (TicketType::Liquid, None),
        (TicketType::Liquid, Some(1)),
    ] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, target, amount).is_err());
    }

    // The first ticket of the fixture.
    assert_eq!(ticket, protocol::types::ids::TicketId::default().to_object_id());

}

/// `pob_tests/one_lock_forever_ticket_if_blocks_missed`: after enough time
/// (with blocks missed) the forever ticket is at its target and withdrawing.
#[test]
fn one_lock_forever_ticket_if_blocks_missed() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("one_lock_forever_ticket_if_blocks_missed", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::LockForever, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    sam_balance -= 100;
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Sixty days later, with blocks missed: at the target and withdrawing.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 60 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 8);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for (target, amount) in [
        (TicketType::LockForever, None),
        (TicketType::LockForever, Some(1)),
        (TicketType::LockForever, Some(100)),
        (TicketType::Lock720Days, None),
        (TicketType::Lock720Days, Some(1)),
        (TicketType::Lock360Days, None),
        (TicketType::Lock360Days, Some(1)),
        (TicketType::Lock180Days, None),
        (TicketType::Lock180Days, Some(1)),
        (TicketType::Liquid, None),
        (TicketType::Liquid, Some(1)),
    ] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, target, amount).is_err());
    }
}

/// `pob_tests/hardfork_time_test`: before hardfork 1270 ticket operations and
/// proposals with them are rejected.
#[test]
fn hardfork_time_test() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::ops::misc::{
        TicketCreateFeeParams, TicketCreateOperation, TicketUpdateFeeParams, TicketUpdateOperation,
    };
    use protocol::types::ids::{AssetId, TicketId};

    let mut fixture = DatabaseFixture::for_test("hardfork_time_test", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_1270_time(), true, SKIP_ALL)
        .unwrap();
    fixture.generate_block();
    fixture.set_expiration();
    actors!(fixture, sam);
    fixture.fund(sam.id, Asset::new(10_000_000 * 100_000, AssetId::default())).unwrap();

    let create = TicketCreateOperation {
        account: sam.id,
        target_type: fc_io::varint::UnsignedInt(TicketType::Lock180Days.value()),
        amount: Asset::new(1, AssetId::default()),
        ..TicketCreateOperation::default()
    };
    fixture.trx.operations = vec![Operation::TicketCreate(create.clone())];
    fixture.set_fees();
    fixture.set_expiration();
    assert!(fixture.push_transaction().is_err());

    let update = TicketUpdateOperation {
        ticket: TicketId::default(),
        account: sam.id,
        target_type: fc_io::varint::UnsignedInt(TicketType::Lock360Days.value()),
        amount_for_new_target: Some(Asset::new(1, AssetId::default())),
        ..TicketUpdateOperation::default()
    };
    fixture.trx.operations = vec![Operation::TicketUpdate(update.clone())];
    fixture.set_fees();
    fixture.set_expiration();
    assert!(fixture.push_transaction().is_err());

    let create = TicketCreateOperation {
        target_type: fc_io::varint::UnsignedInt(TicketType::Lock720Days.value()),
        amount: Asset::new(2, AssetId::default()),
        ..create
    };
    assert!(crate::helpers::try_propose(&mut fixture, Operation::TicketCreate(create), sam.id).is_err());

    let update = TicketUpdateOperation {
        target_type: fc_io::varint::UnsignedInt(TicketType::Lock720Days.value()),
        amount_for_new_target: None,
        ..update
    };
    assert!(crate::helpers::try_propose(&mut fixture, Operation::TicketUpdate(update), sam.id).is_err());
}

/// The first part of `pob_tests/forever_ticket_auto_update_if_blocks_missed`: a forever lock stays
/// liquid and charging for two weeks, and cannot be updated in place.
#[test]
fn forever_ticket_auto_update_if_blocks_missed() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("forever_ticket_auto_update_if_blocks_missed", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::LockForever, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    sam_balance -= 100;
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen days later: no change.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }
    // One more day (fifteen in all): the ticket is upgraded, still charging.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 2);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen more days: no change (still the 180-day lock, value 200).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.value, 100 * 2);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // One more day: the 360-day lock, value 400.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 4);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen more days: no change (still the 360-day lock, value 400).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.value, 100 * 4);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // One more day: the 720-day lock, value 800.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 8);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, amount).is_err());
    }

    // Fourteen more days: no change (still the 720-day lock, value 800).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.value, 100 * 8);

    // One more day: the target is reached, and the ticket withdraws.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100 * 8);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // No longer updatable.
    for (target, amount) in [
        (TicketType::LockForever, None),
        (TicketType::LockForever, Some(1)),
        (TicketType::LockForever, Some(100)),
        (TicketType::Lock720Days, None),
        (TicketType::Lock720Days, Some(1)),
        (TicketType::Lock360Days, None),
        (TicketType::Lock360Days, Some(1)),
        (TicketType::Lock180Days, None),
        (TicketType::Lock180Days, Some(1)),
        (TicketType::Liquid, None),
        (TicketType::Liquid, Some(1)),
    ] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, target, amount).is_err());
    }

    // The first ticket of the fixture.
    assert_eq!(ticket, protocol::types::ids::TicketId::default().to_object_id());

    // 750 days passed: the ticket is stable and its value is used up.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 750 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 0);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for (target, amount) in [
        (TicketType::LockForever, None), (TicketType::LockForever, Some(1)), (TicketType::LockForever, Some(100)),
        (TicketType::Lock720Days, None), (TicketType::Lock720Days, Some(1)),
        (TicketType::Lock360Days, None), (TicketType::Lock360Days, Some(1)),
        (TicketType::Lock180Days, None), (TicketType::Lock180Days, Some(1)),
        (TicketType::Liquid, None), (TicketType::Liquid, Some(1)),
    ] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, target, amount).is_err());
    }

}

/// `pob_tests/one_lock_180_ticket`: the 180-day lock matures and stays stable.
#[test]
fn one_lock_180_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("one_lock_180_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let check = |fixture: &DatabaseFixture, current, value: i64, status: TicketStatus, balance: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), balance);
    };
    let reject = |fixture: &mut DatabaseFixture| {
        for amount in [None, Some(1), Some(100)] {
            assert!(try_update_ticket(fixture, ticket, sam.id, TicketType::Lock180Days, amount).is_err());
        }
    };

    sam_balance -= 100;
    check(&fixture, ObjectTicketType::Liquid, 100, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);

    // Fourteen days: no change.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Liquid, 100, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);

    // One more day: the 180-day lock, stable.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock180Days, 200, TicketStatus::Stable, sam_balance);
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    reject(&mut fixture);

    // Another day: no change.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock180Days, 200, TicketStatus::Stable, sam_balance);
    reject(&mut fixture);

    // Also `pob_tests/upgrade_lock_180_ticket_to_360`.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock360Days, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 200);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 200);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.value, 400);


    // Also `pob_tests/upgrade_lock_180_ticket_to_720`, after the 360 step.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 400);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 400);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.value, 800);

    // Also `pob_tests/upgrade_lock_180_ticket_to_forever`, after reaching 720.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 800);
}

/// `pob_tests/one_lock_360_ticket`: the 360-day lock passes through 180.
#[test]
fn one_lock_360_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("one_lock_360_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let check = |fixture: &DatabaseFixture, current, value: i64, status: TicketStatus, balance: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), balance);
    };
    let reject = |fixture: &mut DatabaseFixture| {
        for amount in [None, Some(1), Some(100)] {
            assert!(try_update_ticket(fixture, ticket, sam.id, TicketType::Lock360Days, amount).is_err());
        }
    };

    sam_balance -= 100;
    check(&fixture, ObjectTicketType::Liquid, 100, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Liquid, 100, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock180Days, 200, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock180Days, 200, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock360Days, 400, TicketStatus::Stable, sam_balance);
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    reject(&mut fixture);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock360Days, 400, TicketStatus::Stable, sam_balance);

    // Also `pob_tests/upgrade_lock_360_ticket_to_720`.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 400);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 400);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.value, 800);

    // Also `pob_tests/upgrade_lock_360_ticket_to_forever`, after reaching 720.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 800);
}

/// `pob_tests/one_lock_720_ticket`: the 720-day lock passes through 180 and
/// 360.
#[test]
fn one_lock_720_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("one_lock_720_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let check = |fixture: &DatabaseFixture, current, value: i64, status: TicketStatus, balance: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), balance);
    };
    let reject = |fixture: &mut DatabaseFixture| {
        for amount in [None, Some(1), Some(100)] {
            assert!(try_update_ticket(fixture, ticket, sam.id, TicketType::Lock720Days, amount).is_err());
        }
    };

    sam_balance -= 100;
    check(&fixture, ObjectTicketType::Liquid, 100, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);

    // 14 + 1 days: the 180-day lock, charging.
    let mut advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Liquid, 100, TicketStatus::Charging, sam_balance);
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock180Days, 200, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);

    // 14 + 1 days: the 360-day lock, charging.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock180Days, 200, TicketStatus::Charging, sam_balance);
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock360Days, 400, TicketStatus::Charging, sam_balance);
    reject(&mut fixture);

    // 14 + 1 days: the 720-day lock, stable.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock360Days, 400, TicketStatus::Charging, sam_balance);
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock720Days, 800, TicketStatus::Stable, sam_balance);
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    reject(&mut fixture);
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock720Days, 800, TicketStatus::Stable, sam_balance);
    // Also `pob_tests/upgrade_lock_720_ticket_to_forever`: the target can be
    // raised once the ticket is stable at 720 days.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 800);

}

/// `pob_tests/withdraw_lock_180_ticket`: withdrawing a matured ticket frees
/// it after its remaining term.
#[test]
fn withdraw_lock_180_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("withdraw_lock_180_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    // Fifteen days: the 180-day lock is stable.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 15 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    // Withdraw it.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // 179 days: no change (the value depends on hardfork 2262).
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 179 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let has_hf_2262 = fixture.db.get_dynamic_global_properties().next_maintenance_time
        >= chain_core::hardfork::hardfork_core_2262_time();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, if has_hf_2262 { 0 } else { 100 });
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // One more day: freed.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    assert!(fixture.db.find::<TicketObject>(ticket).unwrap().is_none());
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance + 100);
}

/// The start of `pob_tests/withdraw_lock_360_ticket`: a withdrawn 360-day
/// ticket steps down to 180 days before becoming liquid.
#[test]
fn withdraw_lock_360_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("withdraw_lock_360_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    // Thirty days: the 360-day lock is stable.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 30 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 200);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // 179 days: no change.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 179 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 200);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // One more day: liquid, still withdrawing.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let has_hf_2262 = fixture.db.get_dynamic_global_properties().next_maintenance_time
        >= chain_core::hardfork::hardfork_core_2262_time();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, if has_hf_2262 { 0 } else { 100 });
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // Another 179 days: still liquid and withdrawing.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 179 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, if has_hf_2262 { 0 } else { 100 });
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // One more day: freed.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    assert!(fixture.db.find::<TicketObject>(ticket).unwrap().is_none());
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance + 100);
}


/// `pob_tests/withdraw_lock_720_ticket`: the full step-down of a withdrawn
/// 720-day ticket (359 + 179 + 179 days).
#[test]
fn withdraw_lock_720_ticket() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("withdraw_lock_720_ticket", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 45 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let has_hf_2262 = |fixture: &DatabaseFixture| {
        fixture.db.get_dynamic_global_properties().next_maintenance_time
            >= chain_core::hardfork::hardfork_core_2262_time()
    };
    // The current type of each step and how long it stays.
    for (current, value, days) in [
        (ObjectTicketType::Lock360Days, 400, 360u32),
        (ObjectTicketType::Lock180Days, 200, 180),
        (ObjectTicketType::Liquid, 0, 180),
    ] {
        let expected = if current == ObjectTicketType::Liquid && has_hf_2262(&fixture) {
            0
        } else if current == ObjectTicketType::Liquid {
            100
        } else {
            value
        };
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, expected);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + (days - 1) * 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
        assert_eq!(ticket_object.value, expected);

        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    }

    assert!(fixture.db.find::<TicketObject>(ticket).unwrap().is_none());
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance + 100);
}

/// `pob_tests/withdraw_lock_720_ticket_if_blocks_missed`: a withdrawn 720-day
/// ticket is freed after its step-down.
#[test]
fn withdraw_lock_720_ticket_if_blocks_missed() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("withdraw_lock_720_ticket_if_blocks_missed", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 45 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 400);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, amount).is_err());
    }

    // 900 days: freed.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 900 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    assert!(fixture.db.find::<TicketObject>(ticket).unwrap().is_none());
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance + 100);
}

/// `pob_tests/downgrade_lock_720_ticket_to_360`.
#[test]
fn downgrade_lock_720_ticket_to_360() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("downgrade_lock_720_ticket_to_360", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 45 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock360Days, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 400);
    let reject = |fixture: &mut DatabaseFixture| {
        for amount in [None, Some(1), Some(100)] {
            assert!(try_update_ticket(fixture, ticket, sam.id, TicketType::Lock360Days, amount).is_err());
        }
    };
    reject(&mut fixture);

    // 359 days: still withdrawing.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 359 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 400);
    reject(&mut fixture);

    // One more day: stable.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.value, 400);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    reject(&mut fixture);
}

/// `pob_tests/downgrade_lock_360_ticket_to_180`.
#[test]
fn downgrade_lock_360_ticket_to_180() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("downgrade_lock_360_ticket_to_180", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 30 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock180Days, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 200);
    let reject = |fixture: &mut DatabaseFixture| {
        for amount in [None, Some(1), Some(100)] {
            assert!(try_update_ticket(fixture, ticket, sam.id, TicketType::Lock180Days, amount).is_err());
        }
    };
    reject(&mut fixture);

    // 179 days: still withdrawing.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 179 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.value, 200);
    reject(&mut fixture);

    // One more day: stable.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.value, 200);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
}


/// `pob_tests/downgrade_lock_720_ticket_to_180`: the downgrade steps down one
/// level at a time (360 days, then 180 days).
#[test]
fn downgrade_lock_720_ticket_to_180() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("downgrade_lock_720_ticket_to_180", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 45 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let sam_balance = fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock180Days, None).unwrap();
    // One level down at a time: 360 for a year, then 180 for half a year.
    for (current, value, days) in [
        (ObjectTicketType::Lock360Days, 400, 360u32),
        (ObjectTicketType::Lock180Days, 200, 180),
    ] {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
        assert_eq!(ticket_object.value, value);
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + (days - 1) * 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
        assert_eq!(ticket_object.value, value);
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    }

    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.value, 200);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
}

/// The first part of `pob_tests/hf2262_test`: the hardfork zeroes the ticket
/// value.
#[test]
fn hf2262_test() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("hf2262_test", "pob_tests");
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2262_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let sam_balance = init_amount - 100;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.account, sam.id);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 100);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // Activate hardfork 2262.
    let create_time = fixture.db.head_block_time();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 0);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // Fourteen days later: value still zero, updates rejected.
    let later = TimePointSec::new(create_time.sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.value, 0);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock180Days, amount).is_err());
    }

    // Updating to liquid with an amount splits the ticket.
    use chain_core::prelude::Index;
    let next_ticket_id = fixture
        .db
        .get_index_type::<chain_core::ticket::TicketIndex>()
        .unwrap()
        .get_next_id();
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, Some(6)).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(94, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 0);
    let second = fixture.db.get::<TicketObject>(next_ticket_id).unwrap().clone();
    assert_eq!(second.target_type, ObjectTicketType::Liquid);
    assert_eq!(second.current_type, ObjectTicketType::Liquid);
    assert_eq!(second.status, TicketStatus::Withdrawing);
    assert_eq!(second.amount, Asset::new(6, protocol::types::ids::AssetId::default()));
    assert_eq!(second.value, 0);

    // One day later the first ticket is stable at 180 days again.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_object.status, TicketStatus::Stable);
    assert_eq!(ticket_object.amount, Asset::new(94, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 94 * 2);
}

/// Create a ticket and advance it to the given lock stage (fifteen days per
/// level). Returns the ticket id and the account balance afterwards.
fn ticket_to_stage(
    fixture: &mut DatabaseFixture,
    sam: AccountId,
    target: TicketType,
) -> (ObjectIdType, i64) {
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    let ticket = create_ticket(fixture, sam, target, 100);
    let days = match target {
        TicketType::Lock180Days => 15,
        TicketType::Lock360Days => 30,
        TicketType::Lock720Days => 45,
        _ => 0,
    };
    if days > 0 {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    }
    let balance = fixture
        .db
        .get_balance(sam, protocol::types::ids::AssetId::default())
        .unwrap()
        .amount
        .get();
    (ticket, balance)
}

/// The first part of `pob_tests/hf2262_auto_update_test`: after 2262 a
/// withdrawn ticket steps down at each auto update.
#[test]
fn hf2262_auto_update_test() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("hf2262_auto_update_test", "pob_tests");
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let (ticket, sam_balance) = ticket_to_stage(&mut fixture, sam.id, TicketType::Lock360Days);

    // Activate hardfork 2262.
    let maintenance_interval = fixture.db.get_global_properties().parameters.maintenance_interval;
    let hardfork = chain_core::hardfork::hardfork_core_2262_time();
    fixture
        .generate_blocks_until(TimePointSec::new(hardfork.sec_since_epoch() - u32::from(maintenance_interval)), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    let next = fixture.db.get_dynamic_global_properties().next_maintenance_time;
    fixture.generate_blocks_until(next, true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let check = |fixture: &DatabaseFixture, current, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    };
    check(&fixture, ObjectTicketType::Lock180Days, 200);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 179 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock180Days, 200);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Liquid, 0);
}

/// The first part of `pob_tests/update_from_charging_to_withdrawing`.
#[test]
fn update_from_charging_to_withdrawing() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("update_from_charging_to_withdrawing", "pob_tests");
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let (ticket, sam_balance) = ticket_to_stage(&mut fixture, sam.id, TicketType::Lock720Days);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();

    // Raise the target to forever: still charging at 720.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 800);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);

    // Fourteen days later: unchanged.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_object.status, TicketStatus::Charging);
    assert_eq!(ticket_object.value, 800);

    // Withdrawing sets the target to liquid and steps the current type down.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
    assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
    assert_eq!(ticket_object.value, 400);
    assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, amount).is_err());
    }
}

/// The first part of `pob_tests/cancel_charging_from_liquid`: a still-liquid
/// ticket can be canceled (target liquid) and becomes withdrawing.
#[test]
fn cancel_charging_from_liquid() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("cancel_charging_from_liquid", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let sam_balance = init_amount - 100;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let check = |fixture: &DatabaseFixture, target, current, status| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, target);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    };
    check(&fixture, ObjectTicketType::Lock360Days, ObjectTicketType::Liquid, TicketStatus::Charging);
    assert_eq!(object(&fixture).value, 100);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock360Days, amount).is_err());
    }
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock360Days, ObjectTicketType::Liquid, TicketStatus::Charging);
    assert_eq!(object(&fixture).value, 100);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock360Days, amount).is_err());
    }

    // Cancel: the target becomes liquid.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Liquid, TicketStatus::Withdrawing);
    assert_eq!(object(&fixture).value, 100);
}

/// The first part of `pob_tests/cancel_charging_from_non_liquid`: a charging
/// ticket can be canceled back to its current lock.
#[test]
fn cancel_charging_from_non_liquid() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("cancel_charging_from_non_liquid", "pob_tests");
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let (ticket, sam_balance) = ticket_to_stage(&mut fixture, sam.id, TicketType::Lock720Days);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let check = |fixture: &DatabaseFixture, target, current, status, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, target);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    };

    // Raise the target to forever: charging at 720.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock720Days, TicketStatus::Charging, 800);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock720Days, TicketStatus::Charging, 800);

    // Cancel back to 720: withdrawing.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, None).unwrap();
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock720Days, TicketStatus::Withdrawing, 800);
    for amount in [None, Some(1), Some(100)] {
        assert!(try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, amount).is_err());
    }
}

/// `pob_tests/update_from_withdrawing_to_charging_step_1`.
#[test]
fn update_from_withdrawing_to_charging_step_1() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("update_from_withdrawing_to_charging_step_1", "pob_tests");
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let (ticket, sam_balance) = ticket_to_stage(&mut fixture, sam.id, TicketType::Lock720Days);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();

    // Withdraw: 360-day current, withdrawing.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let check = |fixture: &DatabaseFixture, target, current, status, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, target);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    };
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Lock360Days, TicketStatus::Withdrawing, 400);
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 114 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Lock360Days, TicketStatus::Withdrawing, 400);

    // Raise the target: charging again, with a downgrade scheduled.
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);
    assert_ne!(object(&fixture).next_type_downgrade_time.sec_since_epoch(), u32::MAX);
}

/// `pob_tests/update_from_withdrawing_to_charging_then_wait`.
#[test]
fn update_from_withdrawing_to_charging_then_wait() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;

    let mut fixture = DatabaseFixture::for_test("update_from_withdrawing_to_charging_then_wait", "pob_tests");
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, protocol::types::ids::AssetId::default())).unwrap();
    let (ticket, sam_balance) = ticket_to_stage(&mut fixture, sam.id, TicketType::Lock720Days);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 114 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();

    let check = |fixture: &DatabaseFixture, current, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, TicketStatus::Charging);
        assert_eq!(ticket_object.amount, Asset::new(100, protocol::types::ids::AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, protocol::types::ids::AssetId::default()).unwrap().amount.get(), sam_balance);
    };
    check(&fixture, ObjectTicketType::Lock360Days, 400);
    assert_ne!(object(&fixture).next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    let down_time = object(&fixture).next_type_downgrade_time;

    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock360Days, 400);
    assert_eq!(object(&fixture).next_type_downgrade_time, down_time);

    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock720Days, 800);
    assert_eq!(object(&fixture).next_type_downgrade_time.sec_since_epoch(), u32::MAX);
}

/// `pob_tests/upgrade_lock_720_ticket_to_forever`.
#[test]
fn upgrade_lock_720_ticket_to_forever() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("upgrade_lock_720_ticket_to_forever", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    // The C++ INVOKE(one_lock_720_ticket) leaves a stable 720-day ticket:
    // the type auto-upgrades every 15 days.
    for _ in 0..3 {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 15 * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    }
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
    }
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, current: ObjectTicketType, status: TicketStatus| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, 100 * 8);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Charging);

    // 14 days later: still charging.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 14 * 86_400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Charging);

    // One more day: withdrawing, and the current type is forever.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 86_400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::LockForever, TicketStatus::Withdrawing);
}

/// `pob_tests/upgrade_lock_360_ticket_to_720`.
#[test]
fn upgrade_lock_360_ticket_to_720() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("upgrade_lock_360_ticket_to_720", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    // The C++ INVOKE(one_lock_360_ticket) leaves a stable 360-day ticket:
    // two 15-day auto upgrades.
    advance(&mut fixture, 15);
    advance(&mut fixture, 15);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.value, 400);
    }
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, current: ObjectTicketType, status: TicketStatus, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, None).unwrap();
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // 14 days later: still charging.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // One more day: the 720-day lock is stable.
    advance(&mut fixture, 1);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, 800);
        assert_eq!(fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(), sam_balance);
    }

    // Still stable a day later.
    advance(&mut fixture, 1);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.value, 800);
    }
}

/// `pob_tests/upgrade_lock_180_ticket_to_360`.
#[test]
fn upgrade_lock_180_ticket_to_360() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("upgrade_lock_180_ticket_to_360", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    // The C++ INVOKE(one_lock_180_ticket) leaves a stable 180-day ticket.
    advance(&mut fixture, 15);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.value, 200);
    }
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, current: ObjectTicketType, status: TicketStatus, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock360Days, None).unwrap();
    check(&fixture, ObjectTicketType::Lock180Days, TicketStatus::Charging, 200);

    // 14 days later: still charging.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock180Days, TicketStatus::Charging, 200);

    // One more day: the 360-day lock is stable.
    advance(&mut fixture, 1);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, 400);
        assert_eq!(fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(), sam_balance);
    }

    // Still stable a day later.
    advance(&mut fixture, 1);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.value, 400);
    }
}

/// `pob_tests/one_lock_forever_ticket_if_too_many_blocks_missed`.
#[test]
fn one_lock_forever_ticket_if_too_many_blocks_missed() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture =
        DatabaseFixture::for_test("one_lock_forever_ticket_if_too_many_blocks_missed", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();
    let mut sam_balance = init_amount;

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::LockForever, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Liquid);
        assert_eq!(ticket_object.status, TicketStatus::Charging);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, 100);
    }
    sam_balance -= 100;
    assert_eq!(fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(), sam_balance);
    let reject = |fixture: &mut DatabaseFixture, target: TicketType, amounts: &[Option<i64>]| {
        for amount in amounts {
            assert!(try_update_ticket(fixture, ticket, sam.id, target, *amount).is_err());
        }
    };
    reject(&mut fixture, TicketType::LockForever, &[None, Some(1), Some(100)]);

    // Long enough for all the lock-forever update steps.
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 1060 * 86_400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, 0);
    }
    assert_eq!(fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(), sam_balance);
    for target in [
        TicketType::LockForever,
        TicketType::Lock720Days,
        TicketType::Lock360Days,
        TicketType::Lock180Days,
        TicketType::Liquid,
    ] {
        reject(&mut fixture, target, &[None, Some(1)]);
    }
}

/// `pob_tests/upgrade_lock_360_ticket_to_forever`.
#[test]
fn upgrade_lock_360_ticket_to_forever() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("upgrade_lock_360_ticket_to_forever", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    // The C++ INVOKE(one_lock_360_ticket) leaves a stable 360-day ticket.
    advance(&mut fixture, 15);
    advance(&mut fixture, 15);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock360Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.value, 400);
    }
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, current: ObjectTicketType, status: TicketStatus, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // 14 days later: still charging at 360.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // One more day: the 720-day lock.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Charging, 800);

    // 14 days later: still charging at 720.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Charging, 800);

    // One more day: withdrawing forever.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::LockForever, TicketStatus::Withdrawing, 800);
}

/// `pob_tests/forever_ticket_auto_update`.
#[test]
fn forever_ticket_auto_update() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("forever_ticket_auto_update", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::LockForever, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    // The C++ INVOKE(one_lock_forever_ticket) leaves the ticket just
    // withdrawing: 15 days per auto-upgrade through 180, 360, 720 and forever.
    for _ in 0..4 {
        advance(&mut fixture, 15);
    }
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.status, TicketStatus::Withdrawing);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, 800);
    }
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, status: TicketStatus, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.account, sam.id);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };
    let check_no_update = |fixture: &mut DatabaseFixture| {
        for target in [
            TicketType::LockForever,
            TicketType::Lock720Days,
            TicketType::Lock360Days,
            TicketType::Lock180Days,
            TicketType::Liquid,
        ] {
            for amount in [None, Some(1)] {
                assert!(try_update_ticket(fixture, ticket, sam.id, target, amount).is_err());
            }
        }
    };
    check(&fixture, TicketStatus::Withdrawing, 800);
    check_no_update(&mut fixture);

    for i in 0..4i64 {
        advance(&mut fixture, 179);
        check(&fixture, TicketStatus::Withdrawing, 100 * 2 * (4 - i));
        check_no_update(&mut fixture);
        advance(&mut fixture, 1);
        if i < 3 {
            check(&fixture, TicketStatus::Withdrawing, 100 * 2 * (3 - i));
        } else {
            check(&fixture, TicketStatus::Stable, 100 * 2 * (3 - i));
            let ticket_object = object(&fixture);
            assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
            assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
        }
        check_no_update(&mut fixture);
    }

    // One more day: still stable.
    advance(&mut fixture, 1);
    check(&fixture, TicketStatus::Stable, 0);
    let ticket_object = object(&fixture);
    assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    check_no_update(&mut fixture);
}

/// `pob_tests/upgrade_lock_180_ticket_to_720`.
#[test]
fn upgrade_lock_180_ticket_to_720() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("upgrade_lock_180_ticket_to_720", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    // The C++ INVOKE(one_lock_180_ticket) leaves a stable 180-day ticket.
    advance(&mut fixture, 15);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock180Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.value, 200);
    }
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, current: ObjectTicketType, status: TicketStatus, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Lock720Days, None).unwrap();
    check(&fixture, ObjectTicketType::Lock180Days, TicketStatus::Charging, 200);

    // 14 days later: still charging at 180.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock180Days, TicketStatus::Charging, 200);

    // One more day: the 360-day lock.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // 14 days later: still charging at 360.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // One more day: the 720-day lock is stable.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Stable, 800);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.next_auto_update_time.sec_since_epoch(), u32::MAX);
        assert_eq!(ticket_object.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    }

    // Still stable a day later.
    advance(&mut fixture, 1);
    {
        let ticket_object = object(&fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.current_type, ObjectTicketType::Lock720Days);
        assert_eq!(ticket_object.status, TicketStatus::Stable);
        assert_eq!(ticket_object.value, 800);
    }
}

/// `pob_tests/upgrade_lock_180_ticket_to_forever`.
#[test]
fn upgrade_lock_180_ticket_to_forever() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    let mut fixture = DatabaseFixture::for_test("upgrade_lock_180_ticket_to_forever", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam);
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, AssetId::default())).unwrap();

    let ticket = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 100);
    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86_400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    // The C++ INVOKE(one_lock_180_ticket) leaves a stable 180-day ticket.
    advance(&mut fixture, 15);
    let sam_balance = fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get();
    let check = |fixture: &DatabaseFixture, current: ObjectTicketType, status: TicketStatus, value: i64| {
        let ticket_object = object(fixture);
        assert_eq!(ticket_object.target_type, ObjectTicketType::LockForever);
        assert_eq!(ticket_object.current_type, current);
        assert_eq!(ticket_object.status, status);
        assert_eq!(ticket_object.amount, Asset::new(100, AssetId::default()));
        assert_eq!(ticket_object.value, value);
        assert_eq!(
            fixture.db.get_balance(sam.id, AssetId::default()).unwrap().amount.get(),
            sam_balance
        );
    };

    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();
    check(&fixture, ObjectTicketType::Lock180Days, TicketStatus::Charging, 200);

    // 14 days later: still charging at 180.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock180Days, TicketStatus::Charging, 200);

    // One more day: the 360-day lock.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // 14 days later: still charging at 360.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock360Days, TicketStatus::Charging, 400);

    // One more day: the 720-day lock.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Charging, 800);

    // 14 days later: still charging at 720.
    advance(&mut fixture, 14);
    check(&fixture, ObjectTicketType::Lock720Days, TicketStatus::Charging, 800);

    // One more day: withdrawing forever.
    advance(&mut fixture, 1);
    check(&fixture, ObjectTicketType::LockForever, TicketStatus::Withdrawing, 800);
}

/// `pob_tests/validation_and_basic_logic_test`: operation validation, proposal
/// validation, fee charging, and ticket updates (in place and splitting).
#[test]
fn validation_and_basic_logic_test() {
    use fc_io::varint::UnsignedInt;
    use parity_vectors::actors;
    use protocol::asset::fee_schedule::FeeParameters;
    use protocol::asset::asset::Asset;
    use protocol::core::base::{GenericOperationResult, OperationResult};
    use protocol::ops::misc::{
        TicketCreateFeeParams, TicketCreateOperation, TicketUpdateFeeParams, TicketUpdateOperation,
    };
    use protocol::types::ids::{AssetId, TicketId};

    use crate::helpers::{create_uia, propose, try_propose};

    let mut fixture = DatabaseFixture::for_test("validation_and_basic_logic_test", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, ted);
    let core = AssetId::default();
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
    fixture.fund(ted.id, Asset::new(init_amount, core)).unwrap();
    let usd = create_uia(&mut fixture, "MYUSD", sam.id, 0).unwrap();
    fixture.issue_uia(sam.id, Asset::new(init_amount, usd)).unwrap();
    fixture.issue_uia(ted.id, Asset::new(init_amount, usd)).unwrap();

    let create_op = |account, target: u64, amount: Asset| TicketCreateOperation {
        account,
        target_type: UnsignedInt(target),
        amount,
        ..TicketCreateOperation::default()
    };
    let update_op = |ticket, account, target: u64, amount: Option<Asset>| TicketUpdateOperation {
        ticket,
        account,
        target_type: UnsignedInt(target),
        amount_for_new_target: amount,
        ..TicketUpdateOperation::default()
    };
    // An operation with the target type not set is rejected both directly and
    // inside a proposal.
    propose(&mut fixture, Operation::TicketCreate(create_op(sam.id, TicketType::Lock720Days.value(), Asset::new(2, core))), sam.id);
    propose(&mut fixture, Operation::TicketUpdate(update_op(TicketId::default(), sam.id, TicketType::Lock720Days.value(), None)), sam.id);

    for (target, amount) in [
        (TicketType::Lock180Days.value(), 0),
        (TicketType::Lock180Days.value(), -1),
        (TicketType::Lock180Days.value(), 1),
        (TicketType::Liquid.value(), 1),
        (TicketType::COUNT, 1),
        (TicketType::COUNT + 1, 1),
    ] {
        let asset = if target == TicketType::Lock180Days.value() && amount == 1 {
            Asset::new(1, usd)
        } else {
            Asset::new(amount, core)
        };
        assert!(fixture.push_operation_void(Operation::TicketCreate(create_op(sam.id, target, asset))).is_err(), "create target={target} amount={amount}");
    }

    fixture.enable_fees().unwrap();
    fixture
        .change_fees(
            &[
                FeeParameters::TicketCreate(TicketCreateFeeParams { fee: 1 }),
                FeeParameters::TicketUpdate(TicketUpdateFeeParams { fee: 2 }),
            ],
            None,
        )
        .unwrap();
    let fee_amount = 50 * 100_000;
    let mut expected_balance = init_amount;
    let ticket_obj = |fixture: &DatabaseFixture, id| fixture.db.get::<TicketObject>(id).unwrap().clone();

    let tick_1 = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 1);
    assert_eq!(ticket_obj(&fixture, tick_1).account, sam.id);
    assert_eq!(ticket_obj(&fixture, tick_1).target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_obj(&fixture, tick_1).amount, Asset::new(1, core));
    expected_balance -= 1 + fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);
    let tick_2 = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 1000);
    assert_eq!(ticket_obj(&fixture, tick_2).target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_obj(&fixture, tick_2).amount, Asset::new(1000, core));
    expected_balance -= 1000 + fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);
    let tick_3 = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 10);
    assert_eq!(ticket_obj(&fixture, tick_3).target_type, ObjectTicketType::Lock720Days);
    assert_eq!(ticket_obj(&fixture, tick_3).amount, Asset::new(10, core));
    expected_balance -= 10 + fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);
    let tick_4 = create_ticket(&mut fixture, sam.id, TicketType::LockForever, 100_000);
    assert_eq!(ticket_obj(&fixture, tick_4).target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_obj(&fixture, tick_4).amount, Asset::new(100_000, core));
    expected_balance -= 100_000 + fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);

    for (target, amount) in [
        (TicketType::Liquid.value(), Some(0)),
        (TicketType::Liquid.value(), Some(-1)),
        (TicketType::Liquid.value(), Some(1)),
        (TicketType::Lock180Days.value(), None),
        (TicketType::Lock180Days.value(), Some(1)),
        (TicketType::COUNT, None),
        (TicketType::COUNT + 1, Some(1)),
    ] {
        let asset = amount.map(|value| {
            if target == TicketType::Liquid.value() && value == 1 {
                Asset::new(1, usd)
            } else {
                Asset::new(value, core)
            }
        });
        assert!(fixture.push_operation_void(Operation::TicketUpdate(update_op(
            TicketId::from_object_id(tick_1).unwrap(), sam.id, target, asset
        ))).is_err(), "update target={target}");
    }
    assert!(fixture.push_operation_void(Operation::TicketUpdate(update_op(
        TicketId::from_object_id(tick_1).unwrap(), ted.id, TicketType::Liquid.value(), Some(Asset::new(1, core))
    ))).is_err());

    let generic = |fixture: &mut DatabaseFixture, op| match fixture.push_operation(op).unwrap() {
        OperationResult::Generic(result) => result,
        other => panic!("expected a generic operation result, got {other:?}"),
    };
    let check_generic = |result: &GenericOperationResult, new: usize, updated: usize, removed: usize| {
        assert_eq!(result.new_objects.len(), new);
        assert_eq!(result.updated_objects.len(), updated);
        assert_eq!(result.removed_objects.len(), removed);
    };

    let result = generic(&mut fixture, Operation::TicketUpdate(update_op(TicketId::from_object_id(tick_1).unwrap(), sam.id, TicketType::Liquid.value(), Some(Asset::new(1, core)))));
    check_generic(&result, 0, 1, 0);
    assert!(result.updated_objects.contains(&tick_1));
    assert_eq!(ticket_obj(&fixture, tick_1).target_type, ObjectTicketType::Liquid);
    assert_eq!(ticket_obj(&fixture, tick_1).amount, Asset::new(1, core));
    expected_balance -= fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);
    assert!(try_update_ticket(&mut fixture, tick_1, sam.id, TicketType::Liquid, None).is_err());

    let result = generic(&mut fixture, Operation::TicketUpdate(update_op(TicketId::from_object_id(tick_1).unwrap(), sam.id, TicketType::LockForever.value(), None)));
    check_generic(&result, 0, 1, 0);
    assert!(result.updated_objects.contains(&tick_1));
    assert_eq!(ticket_obj(&fixture, tick_1).target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_obj(&fixture, tick_1).amount, Asset::new(1, core));
    expected_balance -= fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);

    let result = generic(&mut fixture, Operation::TicketUpdate(update_op(TicketId::from_object_id(tick_2).unwrap(), sam.id, TicketType::Lock180Days.value(), Some(Asset::new(3, core)))));
    check_generic(&result, 1, 1, 0);
    assert!(result.updated_objects.contains(&tick_2));
    assert_eq!(ticket_obj(&fixture, tick_2).target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_obj(&fixture, tick_2).amount, Asset::new(997, core));
    expected_balance -= fee_amount;
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);
    let new_ticket = *result.new_objects.iter().next().unwrap();
    assert!(new_ticket > tick_4);
    assert_eq!(ticket_obj(&fixture, new_ticket).account, sam.id);
    assert_eq!(ticket_obj(&fixture, new_ticket).target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_obj(&fixture, new_ticket).amount, Asset::new(3, core));

    fixture.generate_block();
    assert_eq!(ticket_obj(&fixture, tick_1).target_type, ObjectTicketType::LockForever);
    assert_eq!(ticket_obj(&fixture, tick_1).amount, Asset::new(1, core));
    assert_eq!(ticket_obj(&fixture, tick_2).target_type, ObjectTicketType::Lock360Days);
    assert_eq!(ticket_obj(&fixture, tick_2).amount, Asset::new(997, core));
    assert_eq!(ticket_obj(&fixture, new_ticket).target_type, ObjectTicketType::Lock180Days);
    assert_eq!(ticket_obj(&fixture, new_ticket).amount, Asset::new(3, core));
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), expected_balance);
}

/// `pob_tests/update_from_withdrawing_to_charging_then_withdraw_again`: the
/// full charging/withdrawing state machine after step 1, including ticket
/// splitting and removal.
#[test]
fn update_from_withdrawing_to_charging_then_withdraw_again() {
    use fc_io::varint::UnsignedInt;
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::base::{GenericOperationResult, OperationResult};
    use protocol::types::ids::{AssetId, TicketId};

    let mut fixture = DatabaseFixture::for_test(
        "update_from_withdrawing_to_charging_then_withdraw_again",
        "pob_tests",
    );
    actors!(fixture, sam);
    let core = AssetId::default();
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
    let (ticket, sam_balance) = ticket_to_stage(&mut fixture, sam.id, TicketType::Lock720Days);
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::Liquid, None).unwrap();
    let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + 114 * 86400);
    fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    try_update_ticket(&mut fixture, ticket, sam.id, TicketType::LockForever, None).unwrap();

    let object = |fixture: &DatabaseFixture| fixture.db.get::<TicketObject>(ticket).unwrap().clone();
    let head_plus = |fixture: &DatabaseFixture, days: u32| {
        TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86400)
    };
    let update = |fixture: &mut DatabaseFixture, target: TicketType, amount: Option<i64>| -> GenericOperationResult {
        let op = TicketUpdateOperation {
            ticket: TicketId::from_object_id(ticket).unwrap(),
            account: sam.id,
            target_type: UnsignedInt(target.value()),
            amount_for_new_target: amount.map(|value| Asset::new(value, core)),
            ..TicketUpdateOperation::default()
        };
        match fixture.push_operation(Operation::TicketUpdate(op)).unwrap() {
            OperationResult::Generic(result) => result,
            other => panic!("expected a generic operation result, got {other:?}"),
        }
    };
    let check = |fixture: &DatabaseFixture, target, current, status, amount: i64, value: i64, balance: i64, down_time: u32, auto_time: Option<u32>, ctx: &str| {
        let obj = object(fixture);
        assert_eq!(obj.target_type, target);
        assert_eq!(obj.current_type, current);
        assert_eq!(obj.status, status);
        assert_eq!(obj.amount, Asset::new(amount, core));
        assert_eq!(obj.value, value);
        assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), balance);
        assert_eq!(obj.next_type_downgrade_time.sec_since_epoch(), down_time, "{ctx}: down_time");
        if let Some(auto_time) = auto_time {
            assert_eq!(obj.next_auto_update_time.sec_since_epoch(), auto_time, "{ctx}: auto_time");
        }
    };
    let has_hf_2262 = |fixture: &DatabaseFixture| {
        fixture.db.get_dynamic_global_properties().next_maintenance_time
            > chain_core::hardfork::hardfork_core_2262_time()
    };

    let down_time = object(&fixture).next_type_downgrade_time.sec_since_epoch();
    assert_ne!(down_time, u32::MAX);
    check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock360Days, TicketStatus::Charging, 100, 400, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock3");
    fixture.generate_blocks_until(head_plus(&fixture, 6), true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock360Days, TicketStatus::Charging, 100, 400, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::LockForever, ObjectTicketType::Lock3");

    let result = update(&mut fixture, TicketType::Liquid, None);
    assert!(result.new_objects.is_empty());
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Lock360Days, TicketStatus::Withdrawing, 100, 400, sam_balance, down_time, Some(down_time), "check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Lock360Day");
    fixture.generate_blocks_until(TimePointSec::new(down_time - 86400), true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Lock360Days, TicketStatus::Withdrawing, 100, 400, sam_balance, down_time, Some(down_time), "check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Lock360Day");

    let result = update(&mut fixture, TicketType::Lock720Days, None);
    assert!(result.new_objects.is_empty());
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock360Days, TicketStatus::Charging, 100, 400, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock3");
    fixture.generate_blocks_until(head_plus(&fixture, 6), true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock360Days, TicketStatus::Charging, 100, 400, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock3");
    assert!(object(&fixture).next_type_downgrade_time.sec_since_epoch() < fixture.db.head_block_time().sec_since_epoch());

    let result = update(&mut fixture, TicketType::Lock180Days, None);
    assert!(result.new_objects.is_empty());
    assert_eq!(result.updated_objects.len(), 1);
    let down_time = down_time + 180 * 86400;
    check(&fixture, ObjectTicketType::Lock180Days, ObjectTicketType::Lock180Days, TicketStatus::Withdrawing, 100, 200, sam_balance, down_time, Some(down_time), "check(&fixture, ObjectTicketType::Lock180Days, ObjectTicketType::Lock1");
    fixture.generate_blocks_until(TimePointSec::new(down_time - 86400), true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let result = update(&mut fixture, TicketType::Lock720Days, None);
    assert!(result.new_objects.is_empty());
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock180Days, TicketStatus::Charging, 100, 200, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock1");
    fixture.generate_blocks_until(head_plus(&fixture, 6), true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock180Days, TicketStatus::Charging, 100, 200, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock1");
    assert!(object(&fixture).next_type_downgrade_time.sec_since_epoch() < fixture.db.head_block_time().sec_since_epoch());

    let result = update(&mut fixture, TicketType::Lock180Days, Some(10));
    assert_eq!(result.new_objects.len(), 1);
    assert_eq!(result.updated_objects.len(), 1);
    assert!(result.removed_objects.is_empty());
    assert!(result.updated_objects.contains(&ticket));
    let tick_2 = *result.new_objects.iter().next().unwrap();
    let tick_2_obj = fixture.db.get::<TicketObject>(tick_2).unwrap().clone();
    assert_eq!(tick_2_obj.target_type, ObjectTicketType::Lock180Days);
    assert_eq!(tick_2_obj.current_type, ObjectTicketType::Lock180Days);
    assert_eq!(tick_2_obj.status, TicketStatus::Stable);
    assert_eq!(tick_2_obj.next_auto_update_time.sec_since_epoch(), u32::MAX);
    assert_eq!(tick_2_obj.next_type_downgrade_time.sec_since_epoch(), u32::MAX);
    assert_eq!(tick_2_obj.amount, Asset::new(10, core));
    assert_eq!(tick_2_obj.value, 20);
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock180Days, TicketStatus::Charging, 90, 180, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock1");
    fixture.generate_block();
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock180Days, TicketStatus::Charging, 90, 180, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Lock1");

    let result = update(&mut fixture, TicketType::Lock180Days, None);
    assert!(result.new_objects.is_empty());
    assert_eq!(result.updated_objects.len(), 1);
    check(&fixture, ObjectTicketType::Lock180Days, ObjectTicketType::Lock180Days, TicketStatus::Stable, 90, 180, sam_balance, u32::MAX, Some(u32::MAX), "check(&fixture, ObjectTicketType::Lock180Days, ObjectTicketType::Lock1");

    let result = update(&mut fixture, TicketType::Liquid, None);
    assert!(result.new_objects.is_empty());
    let down_time = object(&fixture).next_type_downgrade_time.sec_since_epoch();
    assert_ne!(down_time, u32::MAX);
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Liquid, TicketStatus::Withdrawing, 90, if has_hf_2262(&fixture) { 0 } else { 90 }, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Liquid, Ti");
    fixture.generate_blocks_until(TimePointSec::new(down_time - 30 * 86400), true, SKIP_ALL).unwrap();
    fixture.set_expiration();

    let result = update(&mut fixture, TicketType::Lock720Days, None);
    assert!(result.new_objects.is_empty());
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liquid, TicketStatus::Charging, 90, if has_hf_2262(&fixture) { 0 } else { 90 }, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liqui");
    let result = update(&mut fixture, TicketType::Liquid, None);
    assert!(result.new_objects.is_empty());
    check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Liquid, TicketStatus::Withdrawing, 90, if has_hf_2262(&fixture) { 0 } else { 90 }, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Liquid, ObjectTicketType::Liquid, Ti");
    fixture.generate_blocks_until(TimePointSec::new(down_time - 86400), true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    let result = update(&mut fixture, TicketType::Lock720Days, None);
    assert!(result.new_objects.is_empty());
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liquid, TicketStatus::Charging, 90, if has_hf_2262(&fixture) { 0 } else { 90 }, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liqui");
    fixture.generate_blocks_until(head_plus(&fixture, 6), true, SKIP_ALL).unwrap();
    fixture.set_expiration();
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liquid, TicketStatus::Charging, 90, if has_hf_2262(&fixture) { 0 } else { 90 }, sam_balance, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liqui");
    assert!(object(&fixture).next_type_downgrade_time.sec_since_epoch() < fixture.db.head_block_time().sec_since_epoch());

    let result = update(&mut fixture, TicketType::Liquid, Some(15));
    assert_eq!(result.new_objects.len(), 1);
    assert_eq!(result.updated_objects.len(), 1);
    assert_eq!(result.removed_objects.len(), 1);
    assert!(result.updated_objects.contains(&ticket));
    let tick_3 = *result.new_objects.iter().next().unwrap();
    assert_eq!(*result.removed_objects.iter().next().unwrap(), tick_3);
    assert!(fixture.db.find::<TicketObject>(tick_3).unwrap().is_none());
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liquid, TicketStatus::Charging, 75, if has_hf_2262(&fixture) { 0 } else { 75 }, sam_balance + 15, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liqui");
    fixture.generate_block();
    check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liquid, TicketStatus::Charging, 75, if has_hf_2262(&fixture) { 0 } else { 75 }, sam_balance + 15, down_time, None, "check(&fixture, ObjectTicketType::Lock720Days, ObjectTicketType::Liqui");

    let result = update(&mut fixture, TicketType::Liquid, None);
    assert!(result.new_objects.is_empty());
    assert!(result.updated_objects.is_empty());
    assert_eq!(result.removed_objects.len(), 1);
    assert_eq!(*result.removed_objects.iter().next().unwrap(), ticket);
    assert!(fixture.db.find::<TicketObject>(ticket).unwrap().is_none());
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_balance + 90);
    fixture.generate_block();
    assert!(fixture.db.find::<TicketObject>(ticket).unwrap().is_none());
    assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_balance + 90);
}

/// `pob_tests/multiple_tickets`: interactions of many tickets across upgrades,
/// downgrades, partial splits and expirations.
#[test]
fn multiple_tickets() {
    use parity_vectors::actors;
    use protocol::asset::asset::Asset;
    use protocol::core::base::{GenericOperationResult, OperationResult};
    use protocol::types::ids::{AssetId, TicketId};

    use crate::voting_tests::create_ticket;

    type State = Option<(ObjectTicketType, ObjectTicketType, TicketStatus, i64, i64)>;
    let mut fixture = DatabaseFixture::for_test("multiple_tickets", "pob_tests");
    fixture
        .generate_blocks_until(chain_core::hardfork::hardfork_core_2103_time(), true, SKIP_ALL)
        .unwrap();
    fixture.set_expiration();
    actors!(fixture, sam, ted);
    let core = AssetId::default();
    let init_amount = 10_000_000i64 * 100_000;
    fixture.fund(sam.id, Asset::new(init_amount, core)).unwrap();
    fixture.fund(ted.id, Asset::new(init_amount, core)).unwrap();
    let mut sam_balance = init_amount;
    let mut ted_balance = init_amount;

    let t1 = create_ticket(&mut fixture, sam.id, TicketType::Lock180Days, 1);
    let t2 = create_ticket(&mut fixture, sam.id, TicketType::Lock360Days, 1000);
    let t3 = create_ticket(&mut fixture, sam.id, TicketType::Lock720Days, 10);
    let t4 = create_ticket(&mut fixture, ted.id, TicketType::LockForever, 100_000);
    sam_balance -= 1 + 1000 + 10;
    ted_balance -= 100_000;
    let mut ids = vec![t1, t2, t3, t4];
    let update = |fixture: &mut DatabaseFixture, ticket, target: TicketType, amount: Option<i64>| -> GenericOperationResult {
        let op = TicketUpdateOperation {
            ticket: TicketId::from_object_id(ticket).unwrap(),
            account: fixture.db.get::<TicketObject>(ticket).unwrap().account,
            target_type: fc_io::varint::UnsignedInt(target.value()),
            amount_for_new_target: amount.map(|value| Asset::new(value, core)),
            ..TicketUpdateOperation::default()
        };
        match fixture.push_operation(Operation::TicketUpdate(op)).unwrap() {
            OperationResult::Generic(result) => result,
            other => panic!("expected a generic result, got {other:?}"),
        }
    };
    let advance = |fixture: &mut DatabaseFixture, days: u32| {
        let later = TimePointSec::new(fixture.db.head_block_time().sec_since_epoch() + days * 86400);
        fixture.generate_blocks_until(later, true, SKIP_ALL).unwrap();
        fixture.set_expiration();
    };
    let check = |fixture: &DatabaseFixture, ids: &[ObjectIdType], expected: &[State], sam_balance: i64, ted_balance: i64, phase: &str| {
        assert_eq!(fixture.db.get_balance(sam.id, core).unwrap().amount.get(), sam_balance, "{phase}: sam");
        assert_eq!(fixture.db.get_balance(ted.id, core).unwrap().amount.get(), ted_balance, "{phase}: ted");
        for (k, id) in ids.iter().enumerate() {
            let actual = fixture.db.find::<TicketObject>(*id).unwrap().map(|o| {
                (o.target_type, o.current_type, o.status, o.amount.amount.get(), o.value)
            });
            assert_eq!(actual, expected[k], "{phase}: ticket{} ({id})", k + 1);
        }
    };
    let L = ObjectTicketType::Liquid;
    let D180 = ObjectTicketType::Lock180Days;
    let D360 = ObjectTicketType::Lock360Days;
    let D720 = ObjectTicketType::Lock720Days;
    let FOREVER = ObjectTicketType::LockForever;
    let C = TicketStatus::Charging;
    let W = TicketStatus::Withdrawing;
    let S = TicketStatus::Stable;
    let st = |t, c, s, a, v| Some((t, c, s, a, v));

    check(&fixture, &ids, &[
        st(D180, L, C, 1, 1), st(D360, L, C, 1000, 1000),
        st(D720, L, C, 10, 10), st(FOREVER, L, C, 100_000, 100_000),
    ], sam_balance, ted_balance, "initial");
    advance(&mut fixture, 1);
    let result = update(&mut fixture, t1, TicketType::Liquid, Some(1));
    assert_eq!(result.new_objects.len(), 0);
    let result = update(&mut fixture, t2, TicketType::Lock180Days, Some(30));
    assert_eq!(result.new_objects.len(), 1);
    let t5 = *result.new_objects.iter().next().unwrap();
    ids.push(t5);
    check(&fixture, &ids, &[
        st(L, L, W, 1, 1), st(D360, L, C, 970, 970), st(D720, L, C, 10, 10),
        st(FOREVER, L, C, 100_000, 100_000), st(D180, L, C, 30, 30),
    ], sam_balance, ted_balance, "day1");
    advance(&mut fixture, 7);
    check(&fixture, &ids, &[
        None, st(D360, L, C, 970, 970), st(D720, L, C, 10, 10),
        st(FOREVER, L, C, 100_000, 100_000), st(D180, L, C, 30, 30),
    ], sam_balance + 1, ted_balance, "day8");
    advance(&mut fixture, 7);
    check(&fixture, &ids, &[
        None, st(D360, D180, C, 970, 1940), st(D720, D180, C, 10, 20),
        st(FOREVER, D180, C, 100_000, 200_000), st(D180, D180, S, 30, 60),
    ], sam_balance + 1, ted_balance, "day15");
    let result = update(&mut fixture, t2, TicketType::Lock180Days, Some(50));
    assert_eq!(result.new_objects.len(), 1);
    let t6 = *result.new_objects.iter().next().unwrap();
    ids.push(t6);
    let result = update(&mut fixture, t2, TicketType::Liquid, Some(20));
    assert_eq!(result.new_objects.len(), 1);
    let t7 = *result.new_objects.iter().next().unwrap();
    ids.push(t7);
    check(&fixture, &ids, &[
        None, st(D360, D180, C, 900, 1800), st(D720, D180, C, 10, 20),
        st(FOREVER, D180, C, 100_000, 200_000), st(D180, D180, S, 30, 60),
        st(D180, D180, W, 50, 100), st(L, L, W, 20, 20),
    ], sam_balance + 1, ted_balance, "splits");
    advance(&mut fixture, 2);
    let result = update(&mut fixture, t5, TicketType::Liquid, Some(12));
    assert_eq!(result.new_objects.len(), 1);
    let t51 = *result.new_objects.iter().next().unwrap();
    ids.push(t51);
    let result = update(&mut fixture, t5, TicketType::LockForever, Some(13));
    assert_eq!(result.new_objects.len(), 1);
    let t52 = *result.new_objects.iter().next().unwrap();
    ids.push(t52);
    check(&fixture, &ids, &[
        None, st(D360, D180, C, 900, 1800), st(D720, D180, C, 10, 20),
        st(FOREVER, D180, C, 100_000, 200_000), st(D180, D180, S, 5, 10),
        st(D180, D180, W, 50, 100), st(L, L, W, 20, 20),
        st(L, L, W, 12, 12), st(FOREVER, D180, C, 13, 26),
    ], sam_balance + 1, ted_balance, "t5 splits");
    advance(&mut fixture, 1);
    let result = update(&mut fixture, t5, TicketType::Liquid, None);
    assert_eq!(result.new_objects.len(), 0);
    let result = update(&mut fixture, t51, TicketType::Lock180Days, Some(12));
    assert_eq!(result.new_objects.len(), 0);
    let result = update(&mut fixture, t7, TicketType::Lock180Days, Some(17));
    assert_eq!(result.new_objects.len(), 1);
    let t8 = *result.new_objects.iter().next().unwrap();
    ids.push(t8);
    let result = update(&mut fixture, t6, TicketType::Liquid, Some(23));
    assert_eq!(result.new_objects.len(), 1);
    let t9 = *result.new_objects.iter().next().unwrap();
    ids.push(t9);
    check(&fixture, &ids, &[
        None, st(D360, D180, C, 900, 1800), st(D720, D180, C, 10, 20),
        st(FOREVER, D180, C, 100_000, 200_000), st(L, L, W, 5, 5),
        st(D180, D180, W, 27, 54), st(L, L, W, 3, 3),
        st(D180, L, C, 12, 12), st(FOREVER, D180, C, 13, 26),
        st(D180, L, C, 17, 17), st(L, D180, W, 23, 46),
    ], sam_balance + 1, ted_balance, "day18");
    advance(&mut fixture, 4);
    check(&fixture, &ids, &[
        None, st(D360, D180, C, 900, 1800), st(D720, D180, C, 10, 20),
        st(FOREVER, D180, C, 100_000, 200_000), st(L, L, W, 5, 5),
        st(D180, D180, S, 27, 54), st(L, L, W, 3, 3),
        st(D180, L, C, 12, 12), st(FOREVER, D180, C, 13, 26),
        st(D180, L, C, 17, 17), st(L, L, W, 23, 23),
    ], sam_balance + 1, ted_balance, "day22");
    advance(&mut fixture, 8);
    check(&fixture, &ids, &[
        None, st(D360, D360, S, 900, 3600), st(D720, D360, C, 10, 40),
        st(FOREVER, D360, C, 100_000, 400_000), st(L, L, W, 5, 5),
        st(D180, D180, S, 27, 54), st(L, L, W, 3, 3),
        st(D180, L, C, 12, 12), st(FOREVER, D180, C, 13, 26),
        st(D180, L, C, 17, 17), st(L, L, W, 23, 23),
    ], sam_balance + 1, ted_balance, "day30");
    advance(&mut fixture, 3);
    check(&fixture, &ids, &[
        None, st(D360, D360, S, 900, 3600), st(D720, D360, C, 10, 40),
        st(FOREVER, D360, C, 100_000, 400_000), st(L, L, W, 5, 5),
        st(D180, D180, S, 27, 54), st(L, L, W, 3, 3),
        st(D180, D180, S, 12, 24), st(FOREVER, D360, C, 13, 52),
        st(D180, D180, S, 17, 34), st(L, L, W, 23, 23),
    ], sam_balance + 1, ted_balance, "day33");
    advance(&mut fixture, 170);
    check(&fixture, &ids, &[
        None, st(D360, D360, S, 900, 3600), st(D720, D720, S, 10, 80),
        st(FOREVER, FOREVER, W, 100_000, 800_000), None,
        st(D180, D180, S, 27, 54), None,
        st(D180, D180, S, 12, 24), st(FOREVER, FOREVER, W, 13, 104),
        st(D180, D180, S, 17, 34), None,
    ], fixture.db.get_balance(sam.id, core).unwrap().amount.get(), ted_balance, "day203");
}
