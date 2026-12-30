//! Account objects: the account itself, its statistics and its per-asset
//! balances, plus the secondary indices that the C++ keeps beside them.
//!
//! Ported from `account_object.hpp` and `account_object.cpp`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chain_types::impl_ids::{
    AccountHistoryId,
    AccountBalanceKind, AccountStatisticsId, AccountStatisticsKind,
};
use protocol::auth::account::AccountOptions;
use protocol::auth::authority::Authority;
use protocol::auth::compat::PublicKey;
use protocol::auth::special_authority::SpecialAuthority;
use protocol::asset::asset::Asset;
use protocol::types::address::Address;
use protocol::types::config::DEFAULT_NETWORK_PERCENT_OF_FEE;
use protocol::types::ids::{AccountId, AccountKind, AssetId, VestingBalanceId};
use protocol::types::object_id::ObjectIdType;

use crate::database::DatabaseView;
use crate::helpers::{ShareType, TimePointSec};
use crate::prelude::*;
use crate::vesting::VestingBalanceObject;

/// `cut_fee(a, p)`: `a * p / GRAPHENE_100_PERCENT` in 128-bit arithmetic.
///
/// The C++ puts `a.value` into an unsigned 128-bit number, so a negative
/// input wraps exactly as it does here; the result is truncated to
/// `uint64_t` and read back as `share_type`. Fees are never negative.
pub fn cut_fee(a: ShareType, p: u16) -> ShareType {
    if a == 0 || p == 0 {
        return 0;
    }
    if p == protocol::types::config::HUNDRED_PERCENT as u16 {
        return a;
    }
    let mut result = a as u128;
    result = result.wrapping_mul(p as u128);
    result /= protocol::types::config::HUNDRED_PERCENT as u128;
    result as u64 as i64
}

crate::chain_object! {
    /// `account_object`: the main account record.
    pub struct AccountObject: AccountKind {
        membership_expiration_date: TimePointSec,
        registrar: AccountId,
        referrer: AccountId,
        lifetime_referrer: AccountId,
        network_fee_percentage: u16 = DEFAULT_NETWORK_PERCENT_OF_FEE as u16,
        lifetime_referrer_fee_percentage: u16 = 0,
        referrer_rewards_percentage: u16 = 0,
        name: String,
        owner: Authority,
        active: Authority,
        options: AccountOptions,
        num_committee_voted: u16 = 0,
        statistics: AccountStatisticsId,
        whitelisting_accounts: FlatSet<AccountId>,
        blacklisting_accounts: FlatSet<AccountId>,
        whitelisted_accounts: FlatSet<AccountId>,
        blacklisted_accounts: FlatSet<AccountId>,
        cashback_vb: Option<VestingBalanceId>,
        owner_special_authority: SpecialAuthority,
        active_special_authority: SpecialAuthority,
        top_n_control_flags: u8 = 0,
        allowed_assets: Option<FlatSet<AssetId>>,
        creation_block_num: u32 = 0,
        creation_time: TimePointSec,
    }
}

impl AccountObject {
    /// `account_object::top_n_control_owner`.
    pub const TOP_N_CONTROL_OWNER: u8 = 1;
    /// `account_object::top_n_control_active`.
    pub const TOP_N_CONTROL_ACTIVE: u8 = 2;

    /// `has_special_authority()`.
    pub fn has_special_authority(&self) -> bool {
        !matches!(
            self.owner_special_authority,
            SpecialAuthority::NoSpecialAuthority(_)
        ) || !matches!(
            self.active_special_authority,
            SpecialAuthority::NoSpecialAuthority(_)
        )
    }

    /// `is_lifetime_member()`.
    pub fn is_lifetime_member(&self) -> bool {
        self.membership_expiration_date == TimePointSec::new(u32::MAX)
    }

    /// `is_basic_account(now)`.
    pub fn is_basic_account(&self, now: TimePointSec) -> bool {
        now > self.membership_expiration_date
    }

    /// `is_annual_member(now)`.
    pub fn is_annual_member(&self, now: TimePointSec) -> bool {
        !self.is_lifetime_member() && !self.is_basic_account(now)
    }

    /// `is_member(now)`.
    pub fn is_member(&self, now: TimePointSec) -> bool {
        !self.is_basic_account(now)
    }

    /// `cashback_balance(db)`: the cashback vesting balance, when set.
    pub fn cashback_balance<'a, D: DatabaseView>(
        &self,
        db: &'a D,
    ) -> Option<&'a VestingBalanceObject> {
        let id = self.cashback_vb?;
        db.find_object(id.to_object_id())?
            .as_any()
            .downcast_ref::<VestingBalanceObject>()
    }
}

crate::index_spec!(ByAccountName for AccountObject: String, OrderedUnique, "by_name", |o| o.name.clone());

crate::prelude::multi_index! {
    /// `account_multi_index_type`.
    pub struct AccountIndices for AccountObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_name: ordered_unique<String> = ByAccountName,
    }
}

/// `account_index`.
db_core::concrete_generic_index!(AccountIndex, AccountObject, AccountIndices);

crate::chain_object! {
    /// `account_statistics_object`: the frequently changing account data.
    pub struct AccountStatisticsObject: AccountStatisticsKind {
        owner: AccountId,
        name: String,
        most_recent_op: AccountHistoryId,
        total_ops: u64 = 0,
        removed_ops: u64 = 0,
        total_core_in_orders: ShareType,
        total_core_inactive: ShareType,
        total_core_pob: ShareType,
        total_core_pol: ShareType,
        total_pob_value: ShareType,
        total_pol_value: ShareType,
        core_in_balance: ShareType,
        has_cashback_vb: bool = false,
        is_voting: bool = false,
        last_vote_time: TimePointSec,
        vp_all: u64 = 0,
        vp_active: u64 = 0,
        vp_committee: u64 = 0,
        vp_witness: u64 = 0,
        vp_worker: u64 = 0,
        vote_tally_time: TimePointSec,
        lifetime_fees_paid: ShareType,
        pending_fees: ShareType,
        pending_vested_fees: ShareType,
    }
}

impl AccountStatisticsObject {
    /// `has_some_core_voting()`.
    pub fn has_some_core_voting(&self) -> bool {
        self.is_voting
            && (self.total_core_in_orders > 0
                || self.core_in_balance > 0
                || self.has_cashback_vb
                || self.total_core_pol > 0)
    }

    /// `has_pending_fees()`.
    pub fn has_pending_fees(&self) -> bool {
        self.pending_fees > 0 || self.pending_vested_fees > 0
    }

    /// `need_maintenance()`.
    pub fn need_maintenance(&self) -> bool {
        self.has_some_core_voting() || self.has_pending_fees()
    }

    /// `pay_fee(core_fee, cashback_vesting_threshold)`.
    pub fn pay_fee(&mut self, core_fee: ShareType, cashback_vesting_threshold: ShareType) {
        if core_fee > cashback_vesting_threshold {
            self.pending_fees = self
                .pending_fees
                .checked_add(core_fee)
                .expect("pending fees do not overflow a share type");
        } else {
            self.pending_vested_fees = self
                .pending_vested_fees
                .checked_add(core_fee)
                .expect("pending fees do not overflow a share type");
        }
    }

    // `process_fees(a, d)` modifies the core dynamic data object, deposits
    // cashback and rewrites the account's referrer, so it is a `Database`
    // method in `db_maint` rather than one of this object's.
}

/// The composite key of `by_maintenance_seq`.
pub type AccountMaintenanceKey = (bool, String);

/// The composite key of `by_voting_power_active`: time descending, power
/// descending.
pub type AccountVotingPowerKey = (Reverse<TimePointSec>, Reverse<u64>);

crate::index_spec!(
    ByAccountMaintenance for AccountStatisticsObject: AccountMaintenanceKey,
    OrderedUnique,
    "by_maintenance_seq",
    |o| (o.need_maintenance(), o.name.clone())
);

crate::index_spec!(
    ByVotingPowerActive for AccountStatisticsObject: AccountVotingPowerKey,
    OrderedNonUnique,
    "by_voting_power_active",
    |o| (Reverse(o.vote_tally_time), Reverse(o.vp_active))
);

crate::prelude::multi_index! {
    /// `account_stats_multi_index_type`.
    pub struct AccountStatisticsIndices for AccountStatisticsObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_maintenance_seq: ordered_unique<AccountMaintenanceKey> = ByAccountMaintenance,
        by_voting_power_active: ordered_non_unique<AccountVotingPowerKey> = ByVotingPowerActive,
    }
}

/// `account_stats_index`.
db_core::concrete_generic_index!(AccountStatisticsIndex, AccountStatisticsObject, AccountStatisticsIndices);

crate::chain_object! {
    /// `account_balance_object`: one account/asset balance.
    pub struct AccountBalanceObject: AccountBalanceKind {
        owner: AccountId,
        asset_type: AssetId,
        balance: ShareType,
        maintenance_flag: bool = false,
    }
}

impl AccountBalanceObject {
    /// `get_balance()`.
    pub fn get_balance(&self) -> Asset {
        Asset::new(self.balance, self.asset_type)
    }

    /// `adjust_balance(delta)`: add a delta of the same asset, and mark CORE
    /// balances for maintenance.
    ///
    /// The C++ `assert`s the asset id; a mismatch panics here too.
    pub fn adjust_balance(&mut self, delta: &Asset) {
        assert!(
            delta.asset_id == self.asset_type,
            "asset ids do not match"
        );
        self.balance = self
            .balance
            .checked_add(delta.amount.get())
            .expect("the balance does not overflow a share type");
        if self.asset_type == AssetId::default() {
            self.maintenance_flag = true;
        }
    }
}

/// The composite key of `by_asset_balance`: asset ascending, balance
/// descending (`std::greater<share_type>`), owner ascending.
pub type AccountBalanceKey = (AssetId, Reverse<ShareType>, AccountId);

crate::index_spec!(
    ByMaintenanceFlag for AccountBalanceObject: bool,
    OrderedNonUnique,
    "by_maintenance_flag",
    |o| o.maintenance_flag
);

crate::index_spec!(
    ByAssetBalance for AccountBalanceObject: AccountBalanceKey,
    OrderedUnique,
    "by_asset_balance",
    |o| (o.asset_type, Reverse(o.balance), o.owner)
);

crate::prelude::multi_index! {
    /// `account_balance_object_multi_index_type`.
    pub struct AccountBalanceIndices for AccountBalanceObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_maintenance_flag: ordered_non_unique<bool> = ByMaintenanceFlag,
        by_asset_balance: ordered_unique<AccountBalanceKey> = ByAssetBalance,
    }
}

/// `account_balance_index`.
db_core::concrete_generic_index!(AccountBalanceIndex, AccountBalanceObject, AccountBalanceIndices);

/// `account_member_index`: reverse lookups from accounts, keys and addresses
/// to the accounts whose authorities reference them.
#[derive(Clone, Debug, Default)]
pub struct AccountMemberIndex {
    pub account_to_account_memberships: BTreeMap<AccountId, BTreeSet<AccountId>>,
    pub account_to_key_memberships: BTreeMap<PublicKey, BTreeSet<AccountId>>,
    pub account_to_address_memberships: BTreeMap<Address, BTreeSet<AccountId>>,
    before_account_members: BTreeSet<AccountId>,
    before_key_members: BTreeSet<PublicKey>,
    before_address_members: BTreeSet<Address>,
}

impl AccountMemberIndex {
    pub fn new() -> Self {
        Self::default()
    }

    fn get_account_members(account: &AccountObject) -> BTreeSet<AccountId> {
        let mut result = BTreeSet::new();
        for (auth, _) in account.owner.account_auths.iter() {
            result.insert(*auth);
        }
        for (auth, _) in account.active.account_auths.iter() {
            result.insert(*auth);
        }
        result
    }

    fn get_key_members(account: &AccountObject) -> BTreeSet<PublicKey> {
        let mut result = BTreeSet::new();
        for (auth, _) in account.owner.key_auths.iter() {
            result.insert(*auth);
        }
        for (auth, _) in account.active.key_auths.iter() {
            result.insert(*auth);
        }
        result.insert(account.options.memo_key);
        result
    }

    fn get_address_members(account: &AccountObject) -> BTreeSet<Address> {
        let mut result = BTreeSet::new();
        for (auth, _) in account.owner.address_auths.iter() {
            result.insert(*auth);
        }
        for (auth, _) in account.active.address_auths.iter() {
            result.insert(*auth);
        }
        result
    }

    fn account_from<'a>(&self, object: &'a dyn Object) -> &'a AccountObject {
        object
            .as_any()
            .downcast_ref::<AccountObject>()
            .expect("the account member index only sees account objects")
    }
}

impl SecondaryIndex for AccountMemberIndex {
    fn object_inserted(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let account = self.account_from(object);
        let account_id = account.get_id();
        for item in Self::get_account_members(account) {
            self.account_to_account_memberships
                .entry(item)
                .or_default()
                .insert(account_id);
        }
        for item in Self::get_key_members(account) {
            self.account_to_key_memberships
                .entry(item)
                .or_default()
                .insert(account_id);
        }
        for item in Self::get_address_members(account) {
            self.account_to_address_memberships
                .entry(item)
                .or_default()
                .insert(account_id);
        }
        Ok(())
    }

    fn object_removed(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let account = self.account_from(object);
        let account_id = account.get_id();
        for item in Self::get_key_members(account) {
            if let Some(set) = self.account_to_key_memberships.get_mut(&item) {
                set.remove(&account_id);
            }
        }
        for item in Self::get_address_members(account) {
            if let Some(set) = self.account_to_address_memberships.get_mut(&item) {
                set.remove(&account_id);
            }
        }
        for item in Self::get_account_members(account) {
            if let Some(set) = self.account_to_account_memberships.get_mut(&item) {
                set.remove(&account_id);
            }
        }
        Ok(())
    }

    fn about_to_modify(&mut self, before: &dyn Object) -> Result<(), IndexError> {
        let account = self.account_from(before);
        self.before_key_members = Self::get_key_members(account);
        self.before_address_members = Self::get_address_members(account);
        self.before_account_members = Self::get_account_members(account);
        Ok(())
    }

    fn object_modified(&mut self, after: &dyn Object) -> Result<(), IndexError> {
        let account = self.account_from(after);
        let account_id = account.get_id();

        let after_account_members = Self::get_account_members(account);
        for removed in self.before_account_members.difference(&after_account_members) {
            if let Some(set) = self.account_to_account_memberships.get_mut(removed) {
                set.remove(&account_id);
            }
        }
        for added in after_account_members.difference(&self.before_account_members) {
            self.account_to_account_memberships
                .entry(*added)
                .or_default()
                .insert(account_id);
        }

        let after_key_members = Self::get_key_members(account);
        for removed in self.before_key_members.difference(&after_key_members) {
            if let Some(set) = self.account_to_key_memberships.get_mut(removed) {
                set.remove(&account_id);
            }
        }
        for added in after_key_members.difference(&self.before_key_members) {
            self.account_to_key_memberships
                .entry(*added)
                .or_default()
                .insert(account_id);
        }

        let after_address_members = Self::get_address_members(account);
        for removed in self.before_address_members.difference(&after_address_members) {
            if let Some(set) = self.account_to_address_memberships.get_mut(removed) {
                set.remove(&account_id);
            }
        }
        for added in after_address_members.difference(&self.before_address_members) {
            self.account_to_address_memberships
                .entry(*added)
                .or_default()
                .insert(account_id);
        }
        Ok(())
    }
}

/// `balances_by_account_index`: fast access to an account's balance objects.
///
/// Deliberate difference: the C++ stores pointers into the balance index. A
/// Rust secondary index cannot borrow the objects it indexes, so this stores
/// the balance objects' ids and the caller looks them up.
#[derive(Clone, Debug, Default)]
pub struct BalancesByAccountIndex {
    balances: Vec<Vec<BTreeMap<AssetId, ObjectIdType>>>,
    ids_being_modified: VecDeque<ObjectIdType>,
}

impl BalancesByAccountIndex {
    /// `balances_by_account_index::bits`.
    pub const BITS: u8 = 20;
    /// `balances_by_account_index::mask`.
    pub const MASK: u64 = (1u64 << 20) - 1;

    pub fn new() -> Self {
        Self::default()
    }

    /// `get_account_balances(acct)`.
    pub fn get_account_balances(
        &self,
        account: AccountId,
    ) -> &BTreeMap<AssetId, ObjectIdType> {
        static EMPTY: BTreeMap<AssetId, ObjectIdType> = BTreeMap::new();
        let chunk = (account.instance >> Self::BITS) as usize;
        let offset = (account.instance & Self::MASK) as usize;
        match self.balances.get(chunk).and_then(|row| row.get(offset)) {
            Some(balances) => balances,
            None => &EMPTY,
        }
    }

    /// `get_account_balance(acct, asset)`.
    pub fn get_account_balance(
        &self,
        account: AccountId,
        asset: AssetId,
    ) -> Option<ObjectIdType> {
        self.get_account_balances(account).get(&asset).copied()
    }

    fn balance_from<'a>(&self, object: &'a dyn Object) -> &'a AccountBalanceObject {
        object
            .as_any()
            .downcast_ref::<AccountBalanceObject>()
            .expect("the balances index only sees account balance objects")
    }
}

impl SecondaryIndex for BalancesByAccountIndex {
    fn object_inserted(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let balance = self.balance_from(object);
        let chunk = (balance.owner.instance >> Self::BITS) as usize;
        let offset = (balance.owner.instance & Self::MASK) as usize;
        while self.balances.len() < chunk + 1 {
            self.balances.push(Vec::new());
        }
        for row in self.balances.iter_mut() {
            if row.is_empty() {
                row.resize(1usize << Self::BITS, BTreeMap::new());
            }
        }
        self.balances[chunk][offset].insert(balance.asset_type, balance.id());
        Ok(())
    }

    fn object_removed(&mut self, object: &dyn Object) -> Result<(), IndexError> {
        let balance = self.balance_from(object);
        let chunk = (balance.owner.instance >> Self::BITS) as usize;
        let offset = (balance.owner.instance & Self::MASK) as usize;
        if self.balances.len() < chunk + 1 {
            return Ok(());
        }
        self.balances[chunk][offset].remove(&balance.asset_type);
        Ok(())
    }

    fn about_to_modify(&mut self, before: &dyn Object) -> Result<(), IndexError> {
        self.ids_being_modified.push_back(before.id());
        Ok(())
    }

    fn object_modified(&mut self, after: &dyn Object) -> Result<(), IndexError> {
        match self.ids_being_modified.pop_front() {
            Some(expected) if expected == after.id() => Ok(()),
            Some(expected) => Err(IndexError::DirectIndexModificationMismatch {
                expected,
                found: after.id(),
            }),
            None => Err(IndexError::DirectIndexModificationMismatch {
                expected: ObjectIdType::default(),
                found: after.id(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn account(instance: u64, name: &str) -> AccountObject {
        let mut object = AccountObject::default();
        object.base.id = ObjectIdType::new(1, 2, instance).unwrap();
        object.name = name.to_string();
        object
    }

    #[test]
    fn account_defaults() {
        let object = AccountObject::default();
        assert_eq!(object.base.id.to_string(), "1.2.0");
        assert_eq!(
            object.membership_expiration_date,
            TimePointSec::default()
        );
        assert_eq!(object.network_fee_percentage, DEFAULT_NETWORK_PERCENT_OF_FEE as u16);
        assert_eq!(object.lifetime_referrer_fee_percentage, 0);
        assert_eq!(object.top_n_control_flags, 0);
        assert!(!object.has_special_authority());
    }

    #[test]
    fn account_membership_helpers() {
        let mut object = AccountObject::default();
        let now = TimePointSec::new(100);
        assert_eq!(object.membership_expiration_date, TimePointSec::new(0));
        assert!(object.is_basic_account(now));
        assert!(!object.is_member(now));
        assert!(!object.is_lifetime_member());

        object.membership_expiration_date = TimePointSec::new(200);
        assert!(!object.is_basic_account(now));
        assert!(object.is_annual_member(now));
        assert!(object.is_member(now));

        object.membership_expiration_date = TimePointSec::new(u32::MAX);
        assert!(object.is_lifetime_member());
        assert!(!object.is_annual_member(now));
    }

    #[test]
    fn account_indices() {
        let mut indices = AccountIndices::new();
        let id = indices.insert_object(account(5, "alice")).unwrap();
        assert_eq!(indices.by_name.find(&"alice".to_string()), Some(&id));
        assert_eq!(indices.by_id.find(&id), Some(&id));

        assert!(matches!(
            indices.insert_object(account(6, "alice")),
            Err(IndexError::DuplicateKey)
        ));
        // The same object id is rejected by the primary index.
        assert!(matches!(
            indices.insert_object(account(5, "bob")),
            Err(IndexError::DuplicateObject(_))
        ));
    }

    #[test]
    fn account_round_trips() {
        let mut object = account(2, "bob");
        object.owner = Authority::with_threshold(1);
        object.owner_special_authority = Default::default();
        object.allowed_assets = Some(FlatSet::new());
        let bytes = pack(&object).unwrap();
        let back: AccountObject = unpack(&bytes).unwrap();
        assert_eq!(back, object);

        let variant = object.to_variant(30).unwrap();
        let restored: AccountObject = FromVariant::from_variant(&variant, 30).unwrap();
        assert_eq!(restored, object);
        // Reflection order puts the id first.
        let fields: Vec<_> = variant
            .get_object()
            .unwrap()
            .iter()
            .map(|entry| entry.key().to_string())
            .collect();
        assert_eq!(fields[0], "id");
        assert_eq!(fields[1], "membership_expiration_date");
    }

    #[test]
    fn statistics_indices_and_invariants() {
        let mut stats = AccountStatisticsObject::default();
        stats.owner = AccountId::new(1).unwrap();
        stats.name = "alice".to_string();
        stats.vote_tally_time = TimePointSec::new(10);
        stats.vp_active = 20;
        assert!(!stats.need_maintenance());

        stats.is_voting = true;
        stats.core_in_balance = 5;
        assert!(stats.has_some_core_voting());
        assert!(stats.need_maintenance());

        stats.pending_fees = 3;
        stats.pay_fee(2, 10);
        assert_eq!(stats.pending_vested_fees, 2);
        stats.pay_fee(11, 10);
        assert_eq!(stats.pending_fees, 14);

        let mut indices = AccountStatisticsIndices::new();
        let id = indices.insert_object(stats.clone()).unwrap();
        assert_eq!(
            indices.by_maintenance_seq.find(&(true, "alice".to_string())),
            Some(&id)
        );
        assert_eq!(
            indices
                .by_voting_power_active
                .find(&(Reverse(TimePointSec::new(10)), Reverse(20)))
                .map(|ids| ids[0]),
            Some(id)
        );

        // by_maintenance_seq is unique.
        let mut duplicate = stats.clone();
        duplicate.base.id = ObjectIdType::new(2, 6, 1).unwrap();
        assert!(matches!(
            indices.insert_object(duplicate),
            Err(IndexError::DuplicateKey)
        ));
        // by_voting_power_active is not.
        let mut other = stats;
        other.base.id = ObjectIdType::new(2, 6, 2).unwrap();
        other.name = "bob".to_string();
        indices.insert_object(other).unwrap();
        assert_eq!(
            indices
                .by_voting_power_active
                .find(&(Reverse(TimePointSec::new(10)), Reverse(20)))
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn balance_indices_order_descending_by_balance() {
        let mut indices = AccountBalanceIndices::new();
        let asset = AssetId::new(1).unwrap();
        let owner = AccountId::new(2).unwrap();
        let mut small = AccountBalanceObject::default();
        small.asset_type = asset;
        small.owner = owner;
        small.balance = 5;
        let small_id = indices.insert_object(small).unwrap();

        let mut large = AccountBalanceObject::default();
        large.base.id = ObjectIdType::new(2, 5, 1).unwrap();
        large.asset_type = asset;
        large.owner = owner;
        large.balance = 10;
        let large_id = indices.insert_object(large).unwrap();

        let order: Vec<_> = indices.by_asset_balance.ids_in_order();
        assert_eq!(order, vec![large_id, small_id], "greater balance first");

        // The same (asset, balance, owner) is a duplicate.
        let mut duplicate = AccountBalanceObject::default();
        duplicate.base.id = ObjectIdType::new(2, 5, 2).unwrap();
        duplicate.asset_type = asset;
        duplicate.owner = owner;
        duplicate.balance = 10;
        assert!(indices.insert_object(duplicate).is_err());
    }

    #[test]
    fn adjust_balance_marks_core_for_maintenance() {
        let mut balance = AccountBalanceObject::default();
        balance.asset_type = AssetId::default();
        balance.adjust_balance(&Asset::new(10, AssetId::default()));
        assert_eq!(balance.balance, 10);
        assert!(balance.maintenance_flag);
        assert_eq!(balance.get_balance().amount.get(), 10);

        let mut other = AccountBalanceObject::default();
        other.asset_type = AssetId::new(2).unwrap();
        other.adjust_balance(&Asset::new(4, AssetId::new(2).unwrap()));
        assert!(!other.maintenance_flag);
    }

    #[test]
    fn cut_fee_matches_the_cpp() {
        assert_eq!(cut_fee(0, 100), 0);
        assert_eq!(cut_fee(100, 0), 0);
        assert_eq!(cut_fee(100, 10_000), 100);
        assert_eq!(cut_fee(100, 2_000), 20);
        assert_eq!(cut_fee(101, 2_000), 20);
    }

    #[test]
    fn account_member_index_tracks_authorities() {
        let mut index = AccountMemberIndex::new();
        let mut object = account(1, "alice");
        object.owner = Authority::with_threshold(1);
        object
            .owner
            .add_account_authority(AccountId::new(2).unwrap(), 1);
        object
            .owner
            .add_key_authority(PublicKey::new([7; 33]), 1);
        object.options.memo_key = PublicKey::new([8; 33]);

        index.object_inserted(&object).unwrap();
        assert!(index
            .account_to_account_memberships
            .get(&AccountId::new(2).unwrap())
            .unwrap()
            .contains(&AccountId::new(1).unwrap()));
        assert_eq!(index.account_to_key_memberships.len(), 2);

        index.about_to_modify(&object).unwrap();
        object
            .owner
            .add_account_authority(AccountId::new(3).unwrap(), 1);
        index.object_modified(&object).unwrap();
        assert!(index
            .account_to_account_memberships
            .contains_key(&AccountId::new(3).unwrap()));

        index.object_removed(&object).unwrap();
        assert!(index
            .account_to_account_memberships
            .get(&AccountId::new(2).unwrap())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn balances_by_account_index_stores_ids() {
        let mut index = BalancesByAccountIndex::new();
        let mut balance = AccountBalanceObject::default();
        balance.base.id = ObjectIdType::new(2, 5, 9).unwrap();
        balance.owner = AccountId::new(3).unwrap();
        balance.asset_type = AssetId::new(1).unwrap();
        index.object_inserted(&balance).unwrap();

        assert_eq!(
            index.get_account_balance(AccountId::new(3).unwrap(), AssetId::new(1).unwrap()),
            Some(balance.base.id)
        );
        assert_eq!(
            index.get_account_balance(AccountId::new(3).unwrap(), AssetId::new(2).unwrap()),
            None
        );
        assert!(index
            .get_account_balances(AccountId::new(4).unwrap())
            .is_empty());

        index.about_to_modify(&balance).unwrap();
        index.object_modified(&balance).unwrap();
        index.object_removed(&balance).unwrap();
        assert!(index
            .get_account_balances(AccountId::new(3).unwrap())
            .is_empty());
    }

    #[test]
    fn statistics_id_is_the_implementation_kind() {
        let stats = AccountStatisticsId::new(4).unwrap();
        assert_eq!(stats.to_string(), "2.6.4");
    }
}
