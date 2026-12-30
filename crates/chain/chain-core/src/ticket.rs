//! `ticket_object`: governance vote tickets.
//!
//! Ported from `ticket_object.hpp` and `ticket_object.cpp`.
//!
//! `ticket_type` lives in `protocol-ops`, but its C++ enum form (with
//! `TICKET_TYPE_COUNT`) and its `FC_REFLECT_ENUM` codec do not, so this crate
//! mirrors the enumerators and converts to and from the protocol enum.

use protocol::ops::misc::TicketType as ProtocolTicketType;
use protocol::types::ids::{AccountId, TicketKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{ShareType, TimePointSec};
use crate::prelude::*;

impl From<ProtocolTicketType> for TicketType {
    fn from(value: ProtocolTicketType) -> Self {
        match value {
            ProtocolTicketType::Liquid => TicketType::Liquid,
            ProtocolTicketType::Lock180Days => TicketType::Lock180Days,
            ProtocolTicketType::Lock360Days => TicketType::Lock360Days,
            ProtocolTicketType::Lock720Days => TicketType::Lock720Days,
            ProtocolTicketType::LockForever => TicketType::LockForever,
        }
    }
}

impl From<TicketType> for ProtocolTicketType {
    fn from(value: TicketType) -> Self {
        match value {
            TicketType::Liquid => ProtocolTicketType::Liquid,
            TicketType::Lock180Days => ProtocolTicketType::Lock180Days,
            TicketType::Lock360Days => ProtocolTicketType::Lock360Days,
            TicketType::Lock720Days => ProtocolTicketType::Lock720Days,
            TicketType::LockForever => ProtocolTicketType::LockForever,
            TicketType::Count => ProtocolTicketType::LockForever,
        }
    }
}

crate::chain_enum! {
    /// `ticket_type`.
    pub enum TicketType {
        Liquid = 0 => "liquid",
        Lock180Days = 1 => "lock_180_days",
        Lock360Days = 2 => "lock_360_days",
        Lock720Days = 3 => "lock_720_days",
        LockForever = 4 => "lock_forever",
        Count = 5 => "TICKET_TYPE_COUNT",
    }
}

crate::chain_enum! {
    /// `ticket_status`.
    pub enum TicketStatus {
        Charging = 0 => "charging",
        Stable = 1 => "stable",
        Withdrawing = 2 => "withdrawing",
        Count = 3 => "TICKET_STATUS_COUNT",
    }
}

crate::chain_enum! {
    /// `ticket_version`.
    pub enum TicketVersion {
        V1 = 1 => "ticket_v1",
        V2 = 2 => "ticket_v2",
    }
}

impl TicketVersion {
    /// The C++ compares the enum to `ticket_v1`/`ticket_v2`.
    pub fn is_v1(self) -> bool {
        matches!(self, TicketVersion::V1)
    }
}

crate::chain_object! {
    /// `ticket_object`.
    pub struct TicketObject: TicketKind {
        account: AccountId,
        target_type: TicketType,
        amount: protocol::asset::asset::Asset,
        current_type: TicketType,
        status: TicketStatus,
        value: ShareType,
        next_auto_update_time: TimePointSec,
        next_type_downgrade_time: TimePointSec = crate::vesting::time_max(),
    }
}

impl TicketObject {
    /// `lock_forever_update_steps`.
    pub const LOCK_FOREVER_UPDATE_STEPS: u32 = 4;
    /// `seconds_per_lock_forever_update_step`.
    pub const SECONDS_PER_LOCK_FOREVER_UPDATE_STEP: u32 = 180 * 86_400;
    /// `seconds_per_charging_step`.
    pub const SECONDS_PER_CHARGING_STEP: u32 = 15 * 86_400;
    /// `seconds_to_cancel_charging`.
    pub const SECONDS_TO_CANCEL_CHARGING: u32 = 7 * 86_400;

    /// `seconds_to_downgrade(i)`.
    ///
    /// The C++ array only has entries for `liquid`, `lock_180_days` and
    /// `lock_360_days`; it is only called after a decrement, so higher types
    /// would be undefined behavior there and panic here.
    pub fn seconds_to_downgrade(i: TicketType) -> u32 {
        const SECONDS: [u32; 3] = [180 * 86_400, 180 * 86_400, 360 * 86_400];
        SECONDS[i.as_u8() as usize]
    }

    /// `value_multiplier(i, version)`.
    pub fn value_multiplier(i: TicketType, version: TicketVersion) -> u8 {
        const V1: [u8; 6] = [1, 2, 4, 8, 8, 0];
        const V2: [u8; 6] = [0, 2, 4, 8, 8, 0];
        let table = if version.is_v1() { &V1 } else { &V2 };
        table[i.as_u8() as usize]
    }

    /// `init_new(now, account, target_type, amount, version)`.
    pub fn init_new(
        &mut self,
        now: TimePointSec,
        new_account: AccountId,
        new_target_type: TicketType,
        new_amount: &protocol::asset::asset::Asset,
        version: TicketVersion,
    ) {
        self.account = new_account;
        self.target_type = new_target_type;
        self.amount = *new_amount;

        self.current_type = TicketType::Liquid;
        self.status = TicketStatus::Charging;
        self.next_auto_update_time =
            crate::vesting::add_seconds(now, Self::SECONDS_PER_CHARGING_STEP);
        self.next_type_downgrade_time = crate::vesting::time_max();

        self.update_value(version);
    }

    /// `init_split(now, old_ticket, target_type, amount, version)`.
    pub fn init_split(
        &mut self,
        now: TimePointSec,
        old_ticket: &TicketObject,
        new_target_type: TicketType,
        new_amount: &protocol::asset::asset::Asset,
        version: TicketVersion,
    ) {
        self.account = old_ticket.account;
        self.target_type = old_ticket.target_type;
        self.amount = *new_amount;

        self.current_type = old_ticket.current_type;
        self.status = old_ticket.status;
        self.next_auto_update_time = old_ticket.next_auto_update_time;
        self.next_type_downgrade_time = old_ticket.next_type_downgrade_time;

        self.update_target_type(now, new_target_type, version);
    }

    /// `update_target_type(now, new_target_type, version)`.
    pub fn update_target_type(
        &mut self,
        now: TimePointSec,
        new_target_type: TicketType,
        version: TicketVersion,
    ) {
        if self.current_type < new_target_type {
            if self.status != TicketStatus::Charging {
                self.status = TicketStatus::Charging;
                self.next_auto_update_time =
                    crate::vesting::add_seconds(now, Self::SECONDS_PER_CHARGING_STEP);
            }
        } else {
            self.status = TicketStatus::Withdrawing;
            if self.next_type_downgrade_time == crate::vesting::time_max() {
                if self.current_type == new_target_type {
                    self.next_type_downgrade_time = crate::vesting::add_seconds(
                        now,
                        Self::SECONDS_TO_CANCEL_CHARGING,
                    );
                } else {
                    self.current_type =
                        TicketType::from_u8(self.current_type.as_u8() - 1).unwrap();
                    self.next_type_downgrade_time = crate::vesting::add_seconds(
                        now,
                        Self::seconds_to_downgrade(self.current_type),
                    );
                }
            }
            self.next_auto_update_time = self.next_type_downgrade_time;
        }
        self.target_type = new_target_type;
        self.update_value(version);
    }

    /// `adjust_amount(delta_amount, version)`.
    pub fn adjust_amount(
        &mut self,
        delta_amount: &protocol::asset::asset::Asset,
        version: TicketVersion,
    ) {
        self.amount
            .checked_add_assign(delta_amount)
            .expect("the ticket amount has the delta's asset");
        self.update_value(version);
    }

    /// `auto_update(version)`.
    pub fn auto_update(&mut self, version: TicketVersion) {
        if self.status == TicketStatus::Charging {
            self.current_type = TicketType::from_u8(self.current_type.as_u8() + 1).unwrap();
            self.next_type_downgrade_time = crate::vesting::time_max();
            if self.current_type < self.target_type {
                self.next_auto_update_time = crate::vesting::add_seconds(
                    self.next_auto_update_time,
                    Self::SECONDS_PER_CHARGING_STEP,
                );
            } else if self.current_type != TicketType::LockForever {
                self.status = TicketStatus::Stable;
                self.next_auto_update_time = crate::vesting::time_max();
            } else {
                self.status = TicketStatus::Withdrawing;
                self.next_auto_update_time = crate::vesting::add_seconds(
                    self.next_auto_update_time,
                    Self::SECONDS_PER_LOCK_FOREVER_UPDATE_STEP,
                );
                self.value = self
                    .amount
                    .amount
                    .get()
                    .checked_mul(Self::value_multiplier(self.current_type, version) as i64)
                    .expect("the ticket value fits a share type");
            }
        } else {
            // status == withdrawing; current_type != liquid, guaranteed by the
            // caller.
            if self.current_type == TicketType::LockForever {
                let mut delta_value = self
                    .amount
                    .amount
                    .get()
                    .checked_mul(Self::value_multiplier(self.current_type, version) as i64)
                    .expect("the ticket value fits a share type")
                    / Self::LOCK_FOREVER_UPDATE_STEPS as i64;
                if delta_value <= 0 {
                    delta_value = 1;
                }
                if self.value <= delta_value {
                    self.value = 0;
                    self.status = TicketStatus::Stable;
                    self.next_auto_update_time = crate::vesting::time_max();
                } else {
                    self.value -= delta_value;
                    self.next_auto_update_time = crate::vesting::add_seconds(
                        self.next_auto_update_time,
                        Self::SECONDS_PER_LOCK_FOREVER_UPDATE_STEP,
                    );
                }
            } else if self.current_type == self.target_type {
                self.status = TicketStatus::Stable;
                self.next_type_downgrade_time = crate::vesting::time_max();
                self.next_auto_update_time = crate::vesting::time_max();
            } else {
                self.current_type =
                    TicketType::from_u8(self.current_type.as_u8() - 1).unwrap();
                self.next_type_downgrade_time = crate::vesting::add_seconds(
                    self.next_type_downgrade_time,
                    Self::seconds_to_downgrade(self.current_type),
                );
                self.next_auto_update_time = self.next_type_downgrade_time;
            }
        }

        self.update_value(version);
    }

    /// `update_value(version)`.
    fn update_value(&mut self, version: TicketVersion) {
        if self.current_type != TicketType::LockForever {
            self.value = self
                .amount
                .amount
                .get()
                .checked_mul(Self::value_multiplier(self.current_type, version) as i64)
                .expect("the ticket value fits a share type");
        }
        // lock forever is updated by auto_update.
    }
}

crate::index_spec!(ByTicketNextUpdate for TicketObject: (TimePointSec, ObjectIdType), OrderedUnique, "by_next_update", |o| (o.next_auto_update_time, o.base.id));
crate::index_spec!(ByTicketAccount for TicketObject: (AccountId, ObjectIdType), OrderedUnique, "by_account", |o| (o.account, o.base.id));

crate::prelude::multi_index! {
    /// `ticket_multi_index_type`.
    pub struct TicketIndices for TicketObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_next_update: ordered_unique<(TimePointSec, ObjectIdType)> = ByTicketNextUpdate,
        by_account: ordered_unique<(AccountId, ObjectIdType)> = ByTicketAccount,
    }
}

/// `ticket_index`.
db_core::concrete_generic_index!(TicketIndex, TicketObject, TicketIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::asset::asset::Asset;
    use protocol::types::ids::AssetId;

    fn core(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    #[test]
    fn enums_match_the_cpp_names() {
        assert_eq!(TicketType::Liquid.name(), "liquid");
        assert_eq!(TicketType::LockForever.as_u8(), 4);
        assert_eq!(TicketType::Count.as_u8(), 5);
        assert_eq!(TicketStatus::from_name("withdrawing"), Some(TicketStatus::Withdrawing));
        assert_eq!(TicketVersion::V1.as_u8(), 1);
        assert_eq!(TicketVersion::V2.as_u8(), 2);
        assert_eq!(TicketType::from(ProtocolTicketType::Lock360Days), TicketType::Lock360Days);
        assert_eq!(ProtocolTicketType::from(TicketType::Lock180Days), ProtocolTicketType::Lock180Days);
    }

    #[test]
    fn value_multipliers() {
        assert_eq!(TicketObject::value_multiplier(TicketType::Liquid, TicketVersion::V1), 1);
        assert_eq!(TicketObject::value_multiplier(TicketType::Liquid, TicketVersion::V2), 0);
        assert_eq!(TicketObject::value_multiplier(TicketType::Lock720Days, TicketVersion::V2), 8);
        assert_eq!(TicketObject::seconds_to_downgrade(TicketType::Lock360Days), 360 * 86_400);
        assert_eq!(TicketObject::seconds_to_downgrade(TicketType::Lock180Days), 180 * 86_400);
    }

    #[test]
    fn init_new_starts_charging() {
        let mut ticket = TicketObject::default();
        ticket.init_new(
            TimePointSec::new(100),
            AccountId::new(1).unwrap(),
            TicketType::Lock180Days,
            &core(10),
            TicketVersion::V2,
        );
        assert_eq!(ticket.account, AccountId::new(1).unwrap());
        assert_eq!(ticket.current_type, TicketType::Liquid);
        assert_eq!(ticket.status, TicketStatus::Charging);
        assert_eq!(
            ticket.next_auto_update_time,
            TimePointSec::new(100 + TicketObject::SECONDS_PER_CHARGING_STEP)
        );
        assert_eq!(ticket.next_type_downgrade_time, crate::vesting::time_max());
        assert_eq!(ticket.value, 0, "v2 gives liquid no value");
    }

    #[test]
    fn auto_update_charges_to_the_target() {
        let mut ticket = TicketObject::default();
        ticket.init_new(
            TimePointSec::new(0),
            AccountId::new(1).unwrap(),
            TicketType::Lock180Days,
            &core(10),
            TicketVersion::V1,
        );
        ticket.auto_update(TicketVersion::V1);
        assert_eq!(ticket.current_type, TicketType::Lock180Days);
        assert_eq!(ticket.status, TicketStatus::Stable);
        assert_eq!(ticket.value, 20);
        assert_eq!(ticket.next_auto_update_time, crate::vesting::time_max());
    }

    #[test]
    fn withdrawing_downgrades() {
        let mut ticket = TicketObject::default();
        ticket.account = AccountId::new(1).unwrap();
        ticket.amount = core(10);
        ticket.current_type = TicketType::Lock360Days;
        ticket.status = TicketStatus::Stable;
        ticket.next_auto_update_time = crate::vesting::time_max();
        ticket.next_type_downgrade_time = crate::vesting::time_max();
        ticket.update_target_type(TimePointSec::new(50), TicketType::Lock180Days, TicketVersion::V1);
        assert_eq!(ticket.status, TicketStatus::Withdrawing);
        // Going from 2 down to 1 took one downgrade step of the new type 1.
        assert_eq!(ticket.current_type, TicketType::Lock180Days);
        assert_eq!(
            ticket.next_type_downgrade_time,
            TimePointSec::new(50 + TicketObject::seconds_to_downgrade(TicketType::Lock180Days))
        );
    }

    #[test]
    fn ticket_indices_and_round_trip() {
        let mut ticket = TicketObject::default();
        ticket.base.id = ObjectIdType::new(1, 18, 2).unwrap();
        ticket.account = AccountId::new(1).unwrap();
        ticket.next_auto_update_time = TimePointSec::new(7);

        let mut indices = TicketIndices::new();
        let id = indices.insert_object(ticket.clone()).unwrap();
        assert_eq!(
            indices.by_next_update.find(&(TimePointSec::new(7), id)),
            Some(&id)
        );
        assert_eq!(
            indices.by_account.find(&(AccountId::new(1).unwrap(), id)),
            Some(&id)
        );

        let bytes = fc_io::raw::pack(&ticket).unwrap();
        assert_eq!(fc_io::raw::unpack::<TicketObject>(&bytes).unwrap(), ticket);
        let variant = ticket.to_variant(10).unwrap();
        assert_eq!(
            <TicketObject as FromVariant>::from_variant(&variant, 10).unwrap(),
            ticket
        );
    }
}
