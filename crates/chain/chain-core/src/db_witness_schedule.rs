//! Witness scheduling and slot arithmetic, port of
//! `libraries/chain/db_witness_schedule.cpp`.
//!
//! These are the functions that map between wall-clock time and witness
//! "slots", maintain the shuffled witness order and update the missed-block
//! counters. `db_block.cpp` calls all of them while applying a block.
//!
//! Deliberate differences:
//!
//! - The C++ indexes `current_shuffled_witnesses` and divides by its size
//!   without a check, which is undefined behavior when no witness is active.
//!   The port returns a [`ChainError::Chain`] instead (and
//!   [`Database::update_witness_schedule`] does nothing), so a database that is
//!   not fully initialized reports an error rather than crashing.
//! - `fc::time_point_sec` arithmetic wraps in the C++; the port uses the same
//!   wrapping helpers from [`crate::vesting`].

use protocol::core::block::SignedBlock;
use protocol::types::config::HUNDRED_PERCENT;
use protocol::types::ids::WitnessId;

use crate::database::{ChainError, Database};
use crate::governance::{WitnessObject, WitnessScheduleObject};
use crate::helpers::TimePointSec;
use crate::vesting::{add_seconds, seconds_between};

/// The xorshift multiplier from <http://xorshift.di.unimi.it/>.
const XORSHIFT_MULTIPLIER: u64 = 2_685_821_657_736_338_717;

impl Database {
    /// `get_scheduled_witness(slot_num)`: the witness for a slot, cycling
    /// through the shuffled schedule by absolute slot number.
    pub fn get_scheduled_witness(&self, slot_num: u32) -> Result<WitnessId, ChainError> {
        let dpo = self.get_dynamic_global_properties();
        let wso = self.get_witness_schedule_object();
        let current_aslot = dpo.current_aslot + u64::from(slot_num);
        let count = wso.current_shuffled_witnesses.len();
        if count == 0 {
            // The C++ computes `current_aslot % 0` (UB) here.
            return Err(ChainError::Chain(
                "no witnesses are scheduled".to_string(),
            ));
        }
        Ok(wso.current_shuffled_witnesses[(current_aslot % count as u64) as usize])
    }

    /// `get_slot_time(slot_num)`: the time of a slot.
    ///
    /// Slot 0 is the time of the last block's slot; slot 1 is the next block
    /// time, plus the maintenance slots when the head block is a maintenance
    /// block.
    pub fn get_slot_time(&self, mut slot_num: u32) -> Result<TimePointSec, ChainError> {
        if slot_num == 0 {
            return Ok(TimePointSec::default());
        }

        let interval = u32::from(self.block_interval());
        let dpo = self.get_dynamic_global_properties();

        if self.head_block_num() == 0 {
            // n.b. first block is at genesis_time plus one block interval
            let genesis_time = dpo.time;
            return Ok(add_seconds(genesis_time, slot_num.wrapping_mul(interval)));
        }

        let head_block_abs_slot = self.head_block_time().sec_since_epoch() / interval;
        let head_slot_time = TimePointSec::new(head_block_abs_slot.wrapping_mul(interval));

        if dpo.maintenance_flag() {
            slot_num = slot_num.wrapping_add(u32::from(
                self.get_global_properties().parameters.maintenance_skip_slots,
            ));
        }

        Ok(add_seconds(head_slot_time, slot_num.wrapping_mul(interval)))
    }

    /// `get_slot_at_time(when)`: the slot that contains a time, or 0 for a
    /// time before the next slot.
    pub fn get_slot_at_time(&self, when: TimePointSec) -> Result<u32, ChainError> {
        let first_slot_time = self.get_slot_time(1)?;
        if when < first_slot_time {
            return Ok(0);
        }
        let elapsed = seconds_between(when, first_slot_time) as u32;
        Ok(elapsed / u32::from(self.block_interval()) + 1)
    }

    /// `update_witness_missed_blocks(b)`: count the slots skipped since the
    /// head block and charge each missed witness.
    ///
    /// Returns the number of missed blocks (the C++ `missed_blocks`).
    pub fn update_witness_missed_blocks(&mut self, b: &SignedBlock) -> Result<u32, ChainError> {
        let mut missed_blocks = self.get_slot_at_time(b.header.header.timestamp)?;
        if missed_blocks == 0 {
            return Err(ChainError::Chain(
                "Trying to push double-produced block onto current block?!".to_string(),
            ));
        }
        missed_blocks -= 1;
        let witnesses = self
            .get_witness_schedule_object()
            .current_shuffled_witnesses
            .clone();
        if (missed_blocks as usize) < witnesses.len() {
            for i in 0..missed_blocks {
                let witness_missed = self.get_scheduled_witness(i + 1)?;
                self.modify::<WitnessObject, _>(witness_missed.to_object_id(), |w| {
                    w.total_missed += 1;
                })?;
            }
        }
        Ok(missed_blocks)
    }

    /// `witness_participation_rate()`: the fraction of the last 128 slots that
    /// were filled, in hundredths of a percent.
    pub fn witness_participation_rate(&self) -> Result<u32, ChainError> {
        let dpo = self.get_dynamic_global_properties();
        let filled = dpo.recent_slots_filled.value().count_ones() as u64;
        Ok((HUNDRED_PERCENT as u64 * filled / 128) as u32)
    }

    /// `update_witness_schedule()`: reshuffle the active witnesses every
    /// `active_witnesses.size()` blocks, seeded by the head block time.
    pub fn update_witness_schedule(&mut self) -> Result<(), ChainError> {
        let active: Vec<WitnessId> = self
            .get_global_properties()
            .active_witnesses
            .iter()
            .copied()
            .collect();
        if active.is_empty() {
            // The C++ takes `head_block_num() % active_witnesses.size()`, UB
            // for an empty set.
            return Ok(());
        }

        if self.head_block_num() % active.len() as u32 == 0 {
            let now_hi = u64::from(self.head_block_time().sec_since_epoch()) << 32;
            let mut shuffled = active;

            for i in 0..shuffled.len() {
                // High performance random generator
                // http://xorshift.di.unimi.it/
                let mut k = now_hi.wrapping_add((i as u64).wrapping_mul(XORSHIFT_MULTIPLIER));
                k ^= k >> 12;
                k ^= k << 25;
                k ^= k >> 27;
                k = k.wrapping_mul(XORSHIFT_MULTIPLIER);

                let jmax = (shuffled.len() - i) as u64;
                let j = i + (k % jmax) as usize;
                shuffled.swap(i, j);
            }

            self.modify::<WitnessScheduleObject, _>(
                WitnessScheduleObject::default().base.id,
                |wso| {
                    wso.current_shuffled_witnesses = shuffled;
                },
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::block::{BlockHeader, SignedBlockHeader};
    use protocol::types::hash_types::BlockIdType;
    use protocol::types::ids::WitnessId;
    use protocol::types::object_id::ObjectIdType;

    use crate::global::{
        DynamicGlobalPropertyObject, GlobalPropertyObject,
    };
    use crate::governance::WitnessScheduleObject;

    /// The core objects, with three witnesses and a shuffled schedule of them.
    fn test_database(head_time: u32, head_num: u32) -> Database {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(head_time);
            dynamic.head_block_number = head_num;
            dynamic.current_aslot = 10;
        })
        .unwrap();
        db.create::<WitnessScheduleObject, _>(|schedule| {
            schedule.current_shuffled_witnesses = vec![
                WitnessId::new(2).unwrap(),
                WitnessId::new(0).unwrap(),
                WitnessId::new(1).unwrap(),
            ];
        })
        .unwrap();
        for witness in 0..3u64 {
            db.create::<WitnessObject, _>(|object| {
                object.witness_account = protocol::types::ids::AccountId::new(witness).unwrap();
                object.vote_id = protocol::auth::vote::VoteIdType::with_type(
                    protocol::auth::vote::VoteType::Witness,
                    witness as u32,
                );
            })
            .unwrap();
        }
        db
    }

    fn make_block(previous: BlockIdType, timestamp: u32) -> SignedBlock {
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous,
                timestamp: TimePointSec::new(timestamp).into(),
                witness: WitnessId::new(0).unwrap(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    #[test]
    fn slot_time_from_genesis() {
        let db = test_database(1000, 0);
        // Slot 0 is the zero time, by definition.
        assert_eq!(db.get_slot_time(0).unwrap(), TimePointSec::default());
        // No head block: genesis time plus the block interval.
        assert_eq!(db.get_slot_time(1).unwrap(), TimePointSec::new(1005));
        assert_eq!(db.get_slot_time(3).unwrap(), TimePointSec::new(1015));
    }

    #[test]
    fn slot_time_from_a_head_block() {
        let db = test_database(1012, 5);
        // head_slot_time is 1012 / 5 * 5 = 1010.
        assert_eq!(db.get_slot_time(1).unwrap(), TimePointSec::new(1015));
        assert_eq!(db.get_slot_time(2).unwrap(), TimePointSec::new(1020));
    }

    #[test]
    fn maintenance_flag_adds_the_skip_slots() {
        let mut db = test_database(1012, 5);
        let skip = db.get_global_properties().parameters.maintenance_skip_slots;
        assert_eq!(skip, 3, "the default skip slots");
        db.modify::<DynamicGlobalPropertyObject, _>(ObjectIdType::new(2, 1, 0).unwrap(), |d| {
            d.dynamic_flags = DynamicGlobalPropertyObject::MAINTENANCE_FLAG;
        })
        .unwrap();
        assert_eq!(
            db.get_slot_time(1).unwrap(),
            TimePointSec::new(1015 + 5 * u32::from(skip))
        );
    }

    #[test]
    fn slot_at_time_inverts_slot_time() {
        let db = test_database(1012, 5);
        // Before the first slot.
        assert_eq!(db.get_slot_at_time(TimePointSec::new(1014)).unwrap(), 0);
        // Exactly the first slot, and inside it.
        assert_eq!(db.get_slot_at_time(TimePointSec::new(1015)).unwrap(), 1);
        assert_eq!(db.get_slot_at_time(TimePointSec::new(1019)).unwrap(), 1);
        assert_eq!(db.get_slot_at_time(TimePointSec::new(1020)).unwrap(), 2);
        for slot in 1..6u32 {
            let time = db.get_slot_time(slot).unwrap();
            assert_eq!(db.get_slot_at_time(time).unwrap(), slot);
        }
    }

    #[test]
    fn scheduled_witness_cycles_in_shuffled_order() {
        let db = test_database(0, 0);
        // current_aslot is 10, the schedule [2, 0, 1].
        // 10 % 3 = 1 -> shuffled[1] = 0.
        assert_eq!(db.get_scheduled_witness(0).unwrap(), WitnessId::new(0).unwrap());
        // 11 % 3 = 2 -> shuffled[2] = 1.
        assert_eq!(db.get_scheduled_witness(1).unwrap(), WitnessId::new(1).unwrap());
        // 12 % 3 = 0 -> shuffled[0] = 2.
        assert_eq!(db.get_scheduled_witness(2).unwrap(), WitnessId::new(2).unwrap());
        // And it repeats.
        assert_eq!(db.get_scheduled_witness(3).unwrap(), WitnessId::new(0).unwrap());
    }

    #[test]
    fn scheduled_witness_without_a_schedule_is_an_error() {
        let mut db = test_database(0, 0);
        db.modify::<WitnessScheduleObject, _>(ObjectIdType::new(2, 12, 0).unwrap(), |s| {
            s.current_shuffled_witnesses.clear();
        })
        .unwrap();
        assert!(matches!(
            db.get_scheduled_witness(1),
            Err(ChainError::Chain(_))
        ));
    }

    #[test]
    fn missed_blocks_are_counted_and_charged() {
        let mut db = test_database(1000, 1);
        // Head slot time 1000, next slot 1005. A block at 1015 is slot 3,
        // so two slots were missed.
        let block = make_block(BlockIdType::default(), 1015);
        let missed = db.update_witness_missed_blocks(&block).unwrap();
        assert_eq!(missed, 2);
        // Each missed slot charged its scheduled witness: slots 1 and 2.
        let scheduled: Vec<u32> = (1..=2)
            .map(|slot| {
                db.get_scheduled_witness(slot)
                    .unwrap()
                    .to_object_id()
                    .instance() as u32
            })
            .collect();
        let mut charged = std::collections::BTreeMap::new();
        for witness in 0..3u64 {
            let object = db.get::<WitnessObject>(WitnessId::new(witness).unwrap().to_object_id()).unwrap();
            charged.insert(witness as u32, object.total_missed);
        }
        let mut expected = std::collections::BTreeMap::new();
        for witness in 0..3u32 {
            expected.insert(witness, 0);
        }
        for witness in scheduled {
            *expected.entry(witness).or_insert(0) += 1;
        }
        assert_eq!(charged, expected);
        assert_eq!(expected.values().sum::<i64>(), 2);
    }

    #[test]
    fn a_block_in_the_same_slot_is_an_error() {
        let mut db = test_database(1000, 1);
        let block = make_block(BlockIdType::default(), 1000);
        assert!(matches!(
            db.update_witness_missed_blocks(&block),
            Err(ChainError::Chain(_))
        ));
    }

    #[test]
    fn more_missed_blocks_than_witnesses_charge_nothing() {
        let mut db = test_database(1000, 1);
        // Slot 10 -> eight missed slots, more than the three scheduled, so
        // the C++ loop does not run.
        let block = make_block(BlockIdType::default(), 1045);
        assert_eq!(db.update_witness_missed_blocks(&block).unwrap(), 8);
        for witness in 0..3u64 {
            let object = db.get::<WitnessObject>(WitnessId::new(witness).unwrap().to_object_id()).unwrap();
            assert_eq!(object.total_missed, 0);
        }
    }

    #[test]
    fn participation_rate_counts_filled_slots() {
        let mut db = test_database(0, 0);
        assert_eq!(db.witness_participation_rate().unwrap(), 0);
        db.modify::<DynamicGlobalPropertyObject, _>(ObjectIdType::new(2, 1, 0).unwrap(), |d| {
            d.recent_slots_filled = crate::helpers::Uint128::new(u128::MAX);
        })
        .unwrap();
        assert_eq!(db.witness_participation_rate().unwrap(), 10_000);
        db.modify::<DynamicGlobalPropertyObject, _>(ObjectIdType::new(2, 1, 0).unwrap(), |d| {
            // Half of the 128 slots filled.
            d.recent_slots_filled = crate::helpers::Uint128::new((1u128 << 64) - 1);
        })
        .unwrap();
        assert_eq!(db.witness_participation_rate().unwrap(), 5_000);
    }

    #[test]
    fn schedule_is_shuffled_deterministically() {
        let mut db = test_database(1234, 3);
        db.modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |g| {
            for witness in 0..3u64 {
                g.active_witnesses.insert(WitnessId::new(witness).unwrap());
            }
        })
        .unwrap();
        // head_block_num 3 is a multiple of 3, so it reshuffles.
        db.update_witness_schedule().unwrap();
        let first = db.get_witness_schedule_object().current_shuffled_witnesses.clone();
        assert_eq!(first.len(), 3);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(
            sorted,
            vec![
                WitnessId::new(0).unwrap(),
                WitnessId::new(1).unwrap(),
                WitnessId::new(2).unwrap()
            ]
        );

        // The same inputs give the same order.
        let mut other = test_database(1234, 3);
        other
            .modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |g| {
                for witness in 0..3u64 {
                    g.active_witnesses.insert(WitnessId::new(witness).unwrap());
                }
            })
            .unwrap();
        other.update_witness_schedule().unwrap();
        assert_eq!(
            other.get_witness_schedule_object().current_shuffled_witnesses,
            first
        );

        // A block number that is not a multiple leaves it alone.
        let mut db = test_database(1234, 4);
        db.modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |g| {
            for witness in 0..3u64 {
                g.active_witnesses.insert(WitnessId::new(witness).unwrap());
            }
        })
        .unwrap();
        let before = db.get_witness_schedule_object().current_shuffled_witnesses.clone();
        db.update_witness_schedule().unwrap();
        assert_eq!(
            db.get_witness_schedule_object().current_shuffled_witnesses,
            before
        );
    }

    #[test]
    fn an_empty_active_set_leaves_the_schedule_alone() {
        let mut db = test_database(0, 0);
        let before = db.get_witness_schedule_object().current_shuffled_witnesses.clone();
        db.update_witness_schedule().unwrap();
        assert_eq!(
            db.get_witness_schedule_object().current_shuffled_witnesses,
            before
        );
    }
}
