//! Vesting balances and their policies.
//!
//! Ported from `vesting_balance_object.hpp` and `vesting_balance_object.cpp`.
//! The policies are pure arithmetic over a balance, a time and an amount; the
//! object dispatches to them exactly as the C++ `static_variant::visit` does.

use protocol::asset::asset::Asset;
use protocol::types::config::MAX_SHARE_SUPPLY;
use protocol::types::ids::{AccountId, AssetId, VestingBalanceKind};
use protocol::types::object_id::ObjectIdType;

use crate::helpers::{ShareType, TimePointSec, Uint128};
use crate::prelude::*;

/// `fc::time_point_sec::maximum()`.
pub fn time_max() -> TimePointSec {
    TimePointSec::new(u32::MAX)
}

/// `time_point_sec + seconds`, which the C++ does in `uint32_t` arithmetic.
pub fn add_seconds(time: TimePointSec, seconds: u32) -> TimePointSec {
    TimePointSec::new(time.sec_since_epoch().wrapping_add(seconds))
}

/// `(a - b).to_seconds()`, signed.
pub fn seconds_between(later: TimePointSec, earlier: TimePointSec) -> i64 {
    later.sec_since_epoch() as i64 - earlier.sec_since_epoch() as i64
}

/// `vesting_policy_context`: the balance, time and amount a policy works on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VestingPolicyContext {
    pub balance: Asset,
    pub now: TimePointSec,
    pub amount: Asset,
}

impl VestingPolicyContext {
    pub fn new(balance: Asset, now: TimePointSec, amount: Asset) -> Self {
        VestingPolicyContext {
            balance,
            now,
            amount,
        }
    }
}

/// `sum_below_max_shares(a, b)`: the amounts are non-negative, and their sum
/// does not exceed the maximum share supply.
pub fn sum_below_max_shares(a: &Asset, b: &Asset) -> bool {
    a.amount.get() <= MAX_SHARE_SUPPLY
        && b.amount.get() <= MAX_SHARE_SUPPLY
        && a.amount
            .get()
            .checked_add(b.amount.get())
            .map(|sum| sum <= MAX_SHARE_SUPPLY)
            .unwrap_or(false)
}

crate::chain_struct! {
    eq
    /// `linear_vesting_policy`: a cliff and then linear vesting.
    pub struct LinearVestingPolicy {
        begin_timestamp: TimePointSec,
        vesting_cliff_seconds: u32 = 0,
        vesting_duration_seconds: u32 = 0,
        begin_balance: ShareType,
    }
}

impl LinearVestingPolicy {
    /// `get_allowed_withdraw(ctx)`.
    pub fn get_allowed_withdraw(&self, ctx: &VestingPolicyContext) -> Asset {
        let mut allowed_withdraw: ShareType = 0;
        if ctx.now > self.begin_timestamp {
            let elapsed_seconds = seconds_between(ctx.now, self.begin_timestamp);
            assert!(elapsed_seconds > 0);
            if elapsed_seconds as u64 >= self.vesting_cliff_seconds as u64 {
                let total_vested: ShareType = if (elapsed_seconds as u64)
                    < self.vesting_duration_seconds as u64
                {
                    let product = (self.begin_balance as i128)
                        .wrapping_mul(elapsed_seconds as i128);
                    (product / self.vesting_duration_seconds.max(1) as i128) as i64
                } else {
                    self.begin_balance
                };
                assert!(total_vested >= 0);
                let withdrawn_already = self
                    .begin_balance
                    .checked_sub(ctx.balance.amount.get())
                    .expect("the balance does not exceed the vesting balance");
                assert!(withdrawn_already >= 0);
                allowed_withdraw = total_vested - withdrawn_already;
                assert!(allowed_withdraw >= 0);
            }
        }
        Asset::new(allowed_withdraw, ctx.balance.asset_id)
    }

    /// `is_deposit_allowed(ctx)`.
    pub fn is_deposit_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        ctx.amount.asset_id == ctx.balance.asset_id
            && sum_below_max_shares(&ctx.amount, &ctx.balance)
    }

    /// `is_deposit_vested_allowed(ctx)`: linear vesting has no vested deposit.
    pub fn is_deposit_vested_allowed(&self, _ctx: &VestingPolicyContext) -> bool {
        false
    }

    /// `is_withdraw_allowed(ctx)`.
    pub fn is_withdraw_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        ctx.amount.asset_id == ctx.balance.asset_id
            && ctx
                .amount
                .checked_le(&self.get_allowed_withdraw(ctx))
                .expect("asset ids match")
    }

    /// `on_deposit(ctx)`: nothing to update.
    pub fn on_deposit(&mut self, _ctx: &VestingPolicyContext) {}

    /// `on_deposit_vested(ctx)`: the C++ throws.
    pub fn on_deposit_vested(&mut self, _ctx: &VestingPolicyContext) -> Result<(), String> {
        Err("May not deposit vested into a linear vesting balance.".to_string())
    }

    /// `on_withdraw(ctx)`: nothing to update.
    pub fn on_withdraw(&mut self, _ctx: &VestingPolicyContext) {}
}

crate::chain_struct! {
    eq
    /// `cdd_vesting_policy`: vesting by accrued coin-days.
    pub struct CddVestingPolicy {
        vesting_seconds: u32 = 0,
        start_claim: TimePointSec,
        coin_seconds_earned: Uint128,
        coin_seconds_earned_last_update: TimePointSec,
    }
}

impl CddVestingPolicy {
    /// `compute_coin_seconds_earned(ctx)`, non-destructively.
    pub fn compute_coin_seconds_earned(&self, ctx: &VestingPolicyContext) -> Uint128 {
        assert!(ctx.now >= self.coin_seconds_earned_last_update);
        let delta_seconds = seconds_between(ctx.now, self.coin_seconds_earned_last_update);
        assert!(delta_seconds >= 0);

        let mut delta_coin_seconds = ctx.balance.amount.get() as u128;
        delta_coin_seconds = delta_coin_seconds.wrapping_mul(delta_seconds as u128);

        let mut coin_seconds_earned_cap = ctx.balance.amount.get() as u128;
        coin_seconds_earned_cap =
            coin_seconds_earned_cap.wrapping_mul(self.vesting_seconds.max(1) as u128);

        Uint128::new(
            (self.coin_seconds_earned.0.wrapping_add(delta_coin_seconds))
                .min(coin_seconds_earned_cap),
        )
    }

    /// `update_coin_seconds_earned(ctx)`.
    pub fn update_coin_seconds_earned(&mut self, ctx: &VestingPolicyContext) {
        self.coin_seconds_earned = self.compute_coin_seconds_earned(ctx);
        self.coin_seconds_earned_last_update = ctx.now;
    }

    /// `get_allowed_withdraw(ctx)`.
    pub fn get_allowed_withdraw(&self, ctx: &VestingPolicyContext) -> Asset {
        if ctx.now <= self.start_claim {
            return Asset::new(0, ctx.balance.asset_id);
        }
        let cs_earned = self.compute_coin_seconds_earned(ctx);
        let withdraw_available = cs_earned.0 / self.vesting_seconds.max(1) as u128;
        assert!(withdraw_available <= ctx.balance.amount.get() as u128);
        Asset::new(withdraw_available as i64, ctx.balance.asset_id)
    }

    /// `on_deposit(ctx)`.
    pub fn on_deposit(&mut self, ctx: &VestingPolicyContext) {
        self.update_coin_seconds_earned(ctx);
    }

    /// `on_deposit_vested(ctx)`.
    pub fn on_deposit_vested(&mut self, ctx: &VestingPolicyContext) {
        self.on_deposit(ctx);
        self.coin_seconds_earned.0 = self
            .coin_seconds_earned
            .0
            .wrapping_add((ctx.amount.amount.get() as u128).wrapping_mul(
                self.vesting_seconds.max(1) as u128,
            ));
    }

    /// `on_withdraw(ctx)`.
    pub fn on_withdraw(&mut self, ctx: &VestingPolicyContext) {
        self.update_coin_seconds_earned(ctx);
        let coin_seconds_needed =
            (ctx.amount.amount.get() as u128).wrapping_mul(self.vesting_seconds.max(1) as u128);
        assert!(coin_seconds_needed <= self.coin_seconds_earned.0);
        self.coin_seconds_earned.0 -= coin_seconds_needed;
    }

    /// `is_deposit_allowed(ctx)`.
    pub fn is_deposit_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        ctx.amount.asset_id == ctx.balance.asset_id
            && sum_below_max_shares(&ctx.amount, &ctx.balance)
    }

    /// `is_deposit_vested_allowed(ctx)`.
    pub fn is_deposit_vested_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        self.is_deposit_allowed(ctx)
    }

    /// `is_withdraw_allowed(ctx)`.
    pub fn is_withdraw_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        ctx.amount
            .checked_le(&self.get_allowed_withdraw(ctx))
            .expect("asset ids match")
    }
}

crate::chain_struct! {
    eq
    /// `instant_vesting_policy`: everything is withdrawable at once.
    pub struct InstantVestingPolicy {}
}

impl InstantVestingPolicy {
    /// `get_allowed_withdraw(ctx)`.
    pub fn get_allowed_withdraw(&self, ctx: &VestingPolicyContext) -> Asset {
        ctx.balance
    }

    /// `is_deposit_allowed(ctx)`.
    pub fn is_deposit_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        ctx.amount.asset_id == ctx.balance.asset_id
            && sum_below_max_shares(&ctx.amount, &ctx.balance)
    }

    /// `is_deposit_vested_allowed(ctx)`.
    pub fn is_deposit_vested_allowed(&self, _ctx: &VestingPolicyContext) -> bool {
        false
    }

    /// `is_withdraw_allowed(ctx)`.
    pub fn is_withdraw_allowed(&self, ctx: &VestingPolicyContext) -> bool {
        ctx.amount.asset_id == ctx.balance.asset_id
            && ctx
                .amount
                .checked_le(&self.get_allowed_withdraw(ctx))
                .expect("asset ids match")
    }

    /// `on_deposit(ctx)`.
    pub fn on_deposit(&mut self, _ctx: &VestingPolicyContext) {}

    /// `on_deposit_vested(ctx)`.
    pub fn on_deposit_vested(&mut self, _ctx: &VestingPolicyContext) {}

    /// `on_withdraw(ctx)`.
    pub fn on_withdraw(&mut self, _ctx: &VestingPolicyContext) {}
}

protocol::impl_static_variant!(VestingPolicy, Linear {
    Linear => 0 => LinearVestingPolicy,
    Cdd => 1 => CddVestingPolicy,
    Instant => 2 => InstantVestingPolicy,
});

crate::chain_enum! {
    /// `vesting_balance_type`.
    pub enum VestingBalanceType {
        Unspecified = 0 => "unspecified",
        Cashback = 1 => "cashback",
        Worker = 2 => "worker",
        Witness = 3 => "witness",
        MarketFeeSharing = 4 => "market_fee_sharing",
    }
}

crate::chain_object! {
    /// `vesting_balance_object`: a balance locked for a period of time.
    pub struct VestingBalanceObject: VestingBalanceKind {
        owner: AccountId,
        balance: Asset,
        policy: VestingPolicy,
        balance_type: VestingBalanceType,
    }
}

impl VestingBalanceObject {
    /// `is_deposit_allowed(now, amount)`.
    pub fn is_deposit_allowed(&self, now: TimePointSec, amount: &Asset) -> bool {
        let ctx = VestingPolicyContext::new(self.balance, now, *amount);
        match &self.policy {
            VestingPolicy::Linear(policy) => policy.is_deposit_allowed(&ctx),
            VestingPolicy::Cdd(policy) => policy.is_deposit_allowed(&ctx),
            VestingPolicy::Instant(policy) => policy.is_deposit_allowed(&ctx),
        }
    }

    /// `is_withdraw_allowed(now, amount)`.
    pub fn is_withdraw_allowed(&self, now: TimePointSec, amount: &Asset) -> bool {
        // The C++ policy asserts that the assets match, which throws; return
        // false instead of panicking in Rattle, where a panic aborts.
        if amount.asset_id != self.balance.asset_id {
            return false;
        }
        let ctx = VestingPolicyContext::new(self.balance, now, *amount);
        let result = match &self.policy {
            VestingPolicy::Linear(policy) => policy.is_withdraw_allowed(&ctx),
            VestingPolicy::Cdd(policy) => policy.is_withdraw_allowed(&ctx),
            VestingPolicy::Instant(policy) => policy.is_withdraw_allowed(&ctx),
        };
        // A policy that allows more than the balance is a programming bug.
        assert!(
            amount
                .checked_le(&self.balance)
                .expect("asset ids match")
                || !result
        );
        result
    }

    /// `deposit(now, amount)`.
    pub fn deposit(&mut self, now: TimePointSec, amount: &Asset) {
        let ctx = VestingPolicyContext::new(self.balance, now, *amount);
        match &mut self.policy {
            VestingPolicy::Linear(policy) => policy.on_deposit(&ctx),
            VestingPolicy::Cdd(policy) => policy.on_deposit(&ctx),
            VestingPolicy::Instant(policy) => policy.on_deposit(&ctx),
        }
        self.balance
            .checked_add_assign(amount)
            .expect("the deposit has the balance's asset");
    }

    /// `deposit_vested(now, amount)`.
    pub fn deposit_vested(&mut self, now: TimePointSec, amount: &Asset) {
        let ctx = VestingPolicyContext::new(self.balance, now, *amount);
        match &mut self.policy {
            VestingPolicy::Linear(policy) => policy
                .on_deposit_vested(&ctx)
                .expect("linear vesting takes no vested deposit"),
            VestingPolicy::Cdd(policy) => policy.on_deposit_vested(&ctx),
            VestingPolicy::Instant(policy) => policy.on_deposit_vested(&ctx),
        }
        self.balance
            .checked_add_assign(amount)
            .expect("the deposit has the balance's asset");
    }

    /// `is_deposit_vested_allowed(now, amount)`.
    pub fn is_deposit_vested_allowed(&self, now: TimePointSec, amount: &Asset) -> bool {
        let ctx = VestingPolicyContext::new(self.balance, now, *amount);
        match &self.policy {
            VestingPolicy::Linear(policy) => policy.is_deposit_vested_allowed(&ctx),
            VestingPolicy::Cdd(policy) => policy.is_deposit_vested_allowed(&ctx),
            VestingPolicy::Instant(policy) => policy.is_deposit_vested_allowed(&ctx),
        }
    }

    /// `withdraw(now, amount)`.
    pub fn withdraw(&mut self, now: TimePointSec, amount: &Asset) {
        assert!(
            amount
                .checked_le(&self.balance)
                .expect("asset ids match"),
            "can not withdraw more than the balance"
        );
        let ctx = VestingPolicyContext::new(self.balance, now, *amount);
        match &mut self.policy {
            VestingPolicy::Linear(policy) => policy.on_withdraw(&ctx),
            VestingPolicy::Cdd(policy) => policy.on_withdraw(&ctx),
            VestingPolicy::Instant(policy) => policy.on_withdraw(&ctx),
        }
        self.balance
            .checked_sub_assign(amount)
            .expect("the withdrawal has the balance's asset");
    }

    /// `get_allowed_withdraw(now)`.
    pub fn get_allowed_withdraw(&self, now: TimePointSec) -> Asset {
        let ctx = VestingPolicyContext::new(self.balance, now, Asset::default());
        match &self.policy {
            VestingPolicy::Linear(policy) => policy.get_allowed_withdraw(&ctx),
            VestingPolicy::Cdd(policy) => policy.get_allowed_withdraw(&ctx),
            VestingPolicy::Instant(policy) => policy.get_allowed_withdraw(&ctx),
        }
    }
}

/// The key of the `by_vesting_type` hashed index.
///
/// For a market-fee-sharing balance the key is `(owner, asset)`, as the C++
/// `vesting_balance_object_equal` says; every other balance is keyed by id.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VestingTypeKey {
    /// A market-fee-sharing balance: owner and asset.
    MarketFeeSharing { owner: AccountId, asset: AssetId },
    /// Every other balance: its id.
    ById(ObjectIdType),
}

crate::index_spec!(ByVestingAccount for VestingBalanceObject: AccountId, OrderedNonUnique, "by_account", |o| o.owner);

crate::index_spec!(
    ByVestingType for VestingBalanceObject: VestingTypeKey,
    HashedUnique,
    "by_vesting_type",
    |o| if o.balance_type == VestingBalanceType::MarketFeeSharing {
        VestingTypeKey::MarketFeeSharing {
            owner: o.owner,
            asset: o.balance.asset_id,
        }
    } else {
        VestingTypeKey::ById(o.base.id)
    }
);

crate::prelude::multi_index! {
    /// `vesting_balance_multi_index_type`.
    pub struct VestingBalanceIndices for VestingBalanceObject {
        by_id: ordered_unique<ObjectIdType> = ById,
        by_account: ordered_non_unique<AccountId> = ByVestingAccount,
        by_vesting_type: hashed_unique<VestingTypeKey> = ByVestingType,
    }
}

/// `vesting_balance_index`.
db_core::concrete_generic_index!(VestingBalanceIndex, VestingBalanceObject, VestingBalanceIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn core(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    #[test]
    fn linear_policy_vests_linearly_after_the_cliff() {
        let policy = LinearVestingPolicy {
            begin_timestamp: TimePointSec::new(100),
            vesting_cliff_seconds: 10,
            vesting_duration_seconds: 100,
            begin_balance: 1_000,
        };
        // Before the cliff.
        let ctx = VestingPolicyContext::new(core(1_000), TimePointSec::new(105), core(0));
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(0));
        // Halfway: 500 vested.
        let ctx = VestingPolicyContext::new(core(1_000), TimePointSec::new(150), core(0));
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(500));
        // After the duration: everything.
        let ctx = VestingPolicyContext::new(core(1_000), TimePointSec::new(300), core(0));
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(1_000));
        // Already withdrawn 400, so only 600 are left at the end.
        let ctx = VestingPolicyContext::new(core(600), TimePointSec::new(300), core(0));
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(600));

        assert!(policy.is_withdraw_allowed(&VestingPolicyContext::new(
            core(1_000),
            TimePointSec::new(150),
            core(100)
        )));
        assert!(!policy.is_withdraw_allowed(&VestingPolicyContext::new(
            core(1_000),
            TimePointSec::new(150),
            core(600)
        )));
    }

    #[test]
    fn cdd_policy_accrues_coin_seconds() {
        let mut policy = CddVestingPolicy {
            vesting_seconds: 100,
            start_claim: TimePointSec::new(0),
            coin_seconds_earned: Uint128::new(0),
            coin_seconds_earned_last_update: TimePointSec::new(100),
        };
        // 1000 held for 10 seconds = 10_000 coin seconds, capped at
        // 1000 * 100.
        let ctx = VestingPolicyContext::new(core(1_000), TimePointSec::new(110), core(0));
        assert_eq!(policy.compute_coin_seconds_earned(&ctx), Uint128::new(10_000));
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(100));
        policy.update_coin_seconds_earned(&ctx);
        assert_eq!(policy.coin_seconds_earned, Uint128::new(10_000));
        assert_eq!(policy.coin_seconds_earned_last_update, TimePointSec::new(110));

        // Claiming before start_claim gives nothing.
        policy.start_claim = TimePointSec::new(200);
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(0));

        // A withdrawal consumes coin seconds.
        policy.start_claim = TimePointSec::new(0);
        policy.on_withdraw(&VestingPolicyContext::new(
            core(1_000),
            TimePointSec::new(110),
            core(50),
        ));
        assert_eq!(policy.coin_seconds_earned, Uint128::new(5_000));
    }

    #[test]
    fn instant_policy_allows_everything() {
        let policy = InstantVestingPolicy {};
        let ctx = VestingPolicyContext::new(core(100), TimePointSec::new(1), core(100));
        assert_eq!(policy.get_allowed_withdraw(&ctx), core(100));
        assert!(policy.is_withdraw_allowed(&ctx));
        assert!(policy.is_deposit_allowed(&ctx));
        assert!(!policy.is_deposit_vested_allowed(&ctx));
    }

    #[test]
    fn vesting_policy_is_a_static_variant() {
        let value = VestingPolicy::Linear(LinearVestingPolicy::default());
        assert_eq!(value.which(), 0);
        let bytes = pack(&value).unwrap();
        assert_eq!(unpack::<VestingPolicy>(&bytes).unwrap(), value);
        let variant = value.to_variant(6).unwrap();
        assert_eq!(VestingPolicy::from_variant(&variant, 6).unwrap(), value);
    }

    #[test]
    fn vesting_balance_indices() {
        let mut object = VestingBalanceObject::default();
        object.base.id = ObjectIdType::new(1, 13, 1).unwrap();
        object.owner = AccountId::new(2).unwrap();
        object.balance = core(10);
        object.policy = VestingPolicy::Instant(InstantVestingPolicy {});
        object.balance_type = VestingBalanceType::MarketFeeSharing;

        let mut indices = VestingBalanceIndices::new();
        let id = indices.insert_object(object.clone()).unwrap();
        assert_eq!(indices.by_account.find(&AccountId::new(2).unwrap()).map(|ids| ids[0]), Some(id));
        assert_eq!(
            indices.by_vesting_type.find(&VestingTypeKey::MarketFeeSharing {
                owner: AccountId::new(2).unwrap(),
                asset: AssetId::default(),
            }),
            Some(&id)
        );

        // A second market-fee-sharing balance for the same account/asset
        // collides in the hashed unique index.
        let mut duplicate = object.clone();
        duplicate.base.id = ObjectIdType::new(1, 13, 2).unwrap();
        assert!(indices.insert_object(duplicate).is_err());

        // A non-market balance is keyed by id and does not collide.
        let mut other = object;
        other.base.id = ObjectIdType::new(1, 13, 3).unwrap();
        other.balance_type = VestingBalanceType::Worker;
        let other_id = indices.insert_object(other).unwrap();
        assert_eq!(
            indices.by_vesting_type.find(&VestingTypeKey::ById(other_id)),
            Some(&other_id)
        );
    }

    #[test]
    fn vesting_balance_deposit_and_withdraw() {
        let mut object = VestingBalanceObject::default();
        object.balance = core(100);
        object.policy = VestingPolicy::Instant(InstantVestingPolicy {});
        assert!(object.is_deposit_allowed(TimePointSec::new(1), &core(10)));
        object.deposit(TimePointSec::new(1), &core(10));
        assert_eq!(object.balance, core(110));
        assert!(object.is_withdraw_allowed(TimePointSec::new(1), &core(110)));
        object.withdraw(TimePointSec::new(1), &core(10));
        assert_eq!(object.balance, core(100));
        assert_eq!(object.get_allowed_withdraw(TimePointSec::new(1)), core(100));

        // A linear balance refuses vested deposits.
        object.policy = VestingPolicy::Linear(LinearVestingPolicy::default());
        assert!(!object.is_deposit_vested_allowed(TimePointSec::new(1), &core(1)));
    }

    #[test]
    fn vesting_balance_round_trips() {
        let mut object = VestingBalanceObject::default();
        object.base.id = ObjectIdType::new(1, 13, 5).unwrap();
        object.owner = AccountId::new(1).unwrap();
        object.balance = core(7);
        object.policy = VestingPolicy::Cdd(CddVestingPolicy::default());
        let bytes = pack(&object).unwrap();
        assert_eq!(unpack::<VestingBalanceObject>(&bytes).unwrap(), object);
        let variant = object.to_variant(10).unwrap();
        assert_eq!(
            <VestingBalanceObject as FromVariant>::from_variant(&variant, 10).unwrap(),
            object
        );
    }

    #[test]
    fn vesting_type_enum_names_match_the_cpp() {
        assert_eq!(VestingBalanceType::default(), VestingBalanceType::Unspecified);
        assert_eq!(VestingBalanceType::MarketFeeSharing.name(), "market_fee_sharing");
        assert_eq!(VestingBalanceType::from_u8(4), Some(VestingBalanceType::MarketFeeSharing));
        assert_eq!(VestingBalanceType::from_u8(9), None);
        let bytes = pack(&VestingBalanceType::Worker).unwrap();
        assert_eq!(bytes, 2i64.to_le_bytes().to_vec());
        assert_eq!(unpack::<VestingBalanceType>(&bytes).unwrap(), VestingBalanceType::Worker);
    }
    #[test]
    fn a_mismatched_withdraw_asset_is_not_allowed() {
        let mut balance = VestingBalanceObject::default();
        balance.balance = Asset::new(10000, protocol::types::ids::AssetId::default());
        balance.policy = VestingPolicy::Cdd(CddVestingPolicy::default());
        assert!(!balance.is_withdraw_allowed(
            TimePointSec::new(1000),
            &Asset::new(1, protocol::types::ids::AssetId::new(1).unwrap())
        ));
        assert!(balance.is_withdraw_allowed(
            TimePointSec::new(1000),
            &Asset::new(1, protocol::types::ids::AssetId::default())
        ));
    }

}
