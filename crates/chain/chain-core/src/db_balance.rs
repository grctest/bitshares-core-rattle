//! Balances and vesting deposits, port of `libraries/chain/db_balance.cpp`.
//!
//! The account balances are `account_balance_object`s reached through the
//! `balances_by_account_index` secondary index. The vesting deposits reuse a
//! compatible balance or create a new one, exactly as the C++.
//!
//! Deliberate differences:
//!
//! - The C++ overloads `get_balance`; Rust has no overloading, so the
//!   account/asset object form is [`Database::get_balance_of`].
//! - Error messages include the account name when the account object exists,
//!   and the bare id otherwise (the C++ would throw from `account(*this)`
//!   before it could format the message).

use protocol::asset::asset::Asset;
use protocol::types::config::{
    COMMITTEE_ACCOUNT, NULL_ACCOUNT, RELAXED_COMMITTEE_ACCOUNT, TEMP_ACCOUNT, WITNESS_ACCOUNT,
};
use protocol::types::ids::{AccountId, AssetId, VestingBalanceId};

use crate::account::{
    AccountBalanceObject, AccountObject, AccountStatisticsObject, BalancesByAccountIndex,
};
use crate::asset::{AssetDynamicDataObject, AssetObject};
use crate::database::{ChainError, Database};
use crate::helpers::{ShareType, TimePointSec, Uint128};
use crate::prelude::*;
use crate::vesting::{
    CddVestingPolicy, InstantVestingPolicy, VestingBalanceObject, VestingBalanceType,
    VestingPolicy, VestingTypeKey,
};

impl Database {
    /// `get_balance(owner, asset_id)`: the account's balance of an asset, or
    /// zero.
    pub fn get_balance(&self, owner: AccountId, asset_id: AssetId) -> Result<Asset, ChainError> {
        let index = self.get_secondary_index::<BalancesByAccountIndex>()?;
        match index.get_account_balance(owner, asset_id) {
            Some(id) => Ok(self.get::<AccountBalanceObject>(id)?.get_balance()),
            None => Ok(Asset::new(0, asset_id)),
        }
    }

    /// `get_balance(owner, asset_obj)`.
    pub fn get_balance_of(
        &self,
        owner: &AccountObject,
        asset_obj: &AssetObject,
    ) -> Result<Asset, ChainError> {
        self.get_balance(owner.get_id(), asset_obj.get_id())
    }

    /// `to_pretty_string(a)`: the asset's amount with its symbol.
    pub fn to_pretty_string(&self, a: &Asset) -> Result<String, ChainError> {
        let asset_obj = self.get::<AssetObject>(a.asset_id.to_object_id())?;
        Ok(asset_obj.amount_to_pretty_string(a.amount.get()))
    }

    /// The account name for an error message, if the account exists.
    fn account_name_or_id(&self, account: AccountId) -> String {
        match self.find::<AccountObject>(account.to_object_id()) {
            Ok(Some(object)) => object.name.clone(),
            _ => account.to_string(),
        }
    }

    /// `adjust_balance(account, delta)`: add to (or subtract from) a balance,
    /// creating it for a positive delta and failing on an overdraft.
    pub fn adjust_balance(&mut self, account: AccountId, delta: Asset) -> Result<(), ChainError> {
        if delta.amount.get() == 0 {
            return Ok(());
        }

        let balance_id = self
            .get_secondary_index::<BalancesByAccountIndex>()?
            .get_account_balance(account, delta.asset_id);

        match balance_id {
            None => {
                if delta.amount.get() <= 0 {
                    let name = self.account_name_or_id(account);
                    let available = self.to_pretty_string(&Asset::new(0, delta.asset_id))?;
                    let required = self.to_pretty_string(&Asset::new(-delta.amount.get(), delta.asset_id))?;
                    return Err(ChainError::Chain(format!(
                        "Insufficient Balance: {name}'s balance of {available} is less than required {required}"
                    )));
                }
                self.create::<AccountBalanceObject, _>(|balance| {
                    balance.owner = account;
                    balance.asset_type = delta.asset_id;
                    balance.balance = delta.amount.get();
                    if balance.asset_type == AssetId::default() {
                        balance.maintenance_flag = true;
                    }
                })?;
            }
            Some(id) => {
                if delta.amount.get() < 0 {
                    let current = self.get::<AccountBalanceObject>(id)?.get_balance();
                    if !current
                        .checked_ge(&Asset::new(-delta.amount.get(), delta.asset_id))
                        .map_err(ChainError::Exception)?
                    {
                        let name = self.account_name_or_id(account);
                        let available = self.to_pretty_string(&current)?;
                        let required = self.to_pretty_string(&Asset::new(-delta.amount.get(), delta.asset_id))?;
                        return Err(ChainError::Chain(format!(
                            "Insufficient Balance: {name}'s balance of {available} is less than required {required}"
                        )));
                    }
                }
                self.modify::<AccountBalanceObject, _>(id, |balance| {
                    balance.adjust_balance(&delta);
                })?;
            }
        }
        Ok(())
    }

    /// `get_market_fee_vesting_balance(account_id, asset_id)`.
    pub fn get_market_fee_vesting_balance(
        &self,
        account_id: AccountId,
        asset_id: AssetId,
    ) -> Result<Asset, ChainError> {
        let index = self.get_index_type::<crate::vesting::VestingBalanceIndex>()?;
        let key = VestingTypeKey::MarketFeeSharing {
            owner: account_id,
            asset: asset_id,
        };
        match index.indices().by_vesting_type.find(&key) {
            Some(id) => Ok(index
                .indices()
                .get(*id)
                .expect("the vesting index is consistent")
                .balance),
            None => Ok(Asset::new(0, asset_id)),
        }
    }

    /// `deposit_market_fee_vesting_balance(account_id, delta)`.
    pub fn deposit_market_fee_vesting_balance(
        &mut self,
        account_id: AccountId,
        delta: Asset,
    ) -> Result<(), ChainError> {
        if delta.amount.get() < 0 {
            return Err(ChainError::Chain(
                "Invalid negative value for balance".to_string(),
            ));
        }
        if delta.amount.get() == 0 {
            return Ok(());
        }

        let key = VestingTypeKey::MarketFeeSharing {
            owner: account_id,
            asset: delta.asset_id,
        };
        let existing = self
            .get_index_type::<crate::vesting::VestingBalanceIndex>()?
            .indices()
            .by_vesting_type
            .find(&key)
            .copied();

        let block_time = self.head_block_time();
        match existing {
            None => {
                self.create::<VestingBalanceObject, _>(|vbo| {
                    vbo.owner = account_id;
                    vbo.balance = delta;
                    vbo.balance_type = VestingBalanceType::MarketFeeSharing;
                    vbo.policy = VestingPolicy::Instant(InstantVestingPolicy {});
                })?;
            }
            Some(id) => {
                self.modify::<VestingBalanceObject, _>(id, |vbo| {
                    vbo.deposit_vested(block_time, &delta);
                })?;
            }
        }
        Ok(())
    }

    /// `deposit_lazy_vesting(ovbid, amount, req_vesting_seconds, balance_type,
    /// req_owner, require_vesting)`: deposit into an existing compatible CDD
    /// balance, or create one. Returns the new balance id when one was
    /// created.
    #[allow(clippy::too_many_arguments)]
    pub fn deposit_lazy_vesting(
        &mut self,
        ovbid: Option<VestingBalanceId>,
        amount: ShareType,
        req_vesting_seconds: u32,
        balance_type: VestingBalanceType,
        req_owner: AccountId,
        require_vesting: bool,
    ) -> Result<Option<VestingBalanceId>, ChainError> {
        if amount == 0 {
            return Ok(None);
        }
        let now = self.head_block_time();

        if let Some(vbid) = ovbid {
            let compatible = {
                let vbo = self.get::<VestingBalanceObject>(vbid.to_object_id())?;
                vbo.owner == req_owner
                    && match &vbo.policy {
                        VestingPolicy::Cdd(policy) => policy.vesting_seconds == req_vesting_seconds,
                        _ => false,
                    }
            };
            if compatible {
                self.modify::<VestingBalanceObject, _>(vbid.to_object_id(), |vbo| {
                    if require_vesting {
                        vbo.deposit(now, &Asset::new(amount, vbo.balance.asset_id));
                    } else {
                        vbo.deposit_vested(now, &Asset::new(amount, vbo.balance.asset_id));
                    }
                })?;
                return Ok(None);
            }
        }

        let mut policy = CddVestingPolicy {
            vesting_seconds: req_vesting_seconds,
            ..CddVestingPolicy::default()
        };
        policy.coin_seconds_earned = Uint128::new(if require_vesting {
            0
        } else {
            (amount as u128).wrapping_mul(policy.vesting_seconds as u128)
        });
        policy.coin_seconds_earned_last_update = now;

        let id = self.create::<VestingBalanceObject, _>(|vbo| {
            vbo.owner = req_owner;
            vbo.balance = Asset::new(amount, AssetId::default());
            vbo.balance_type = balance_type;
            vbo.policy = VestingPolicy::Cdd(policy);
        })?;
        Ok(Some(
            VestingBalanceId::from_object_id(id).map_err(|error| ChainError::Chain(error.to_string()))?,
        ))
    }

    /// `deposit_cashback(acct, amount, require_vesting)`.
    pub fn deposit_cashback(
        &mut self,
        acct: &AccountObject,
        amount: ShareType,
        require_vesting: bool,
    ) -> Result<(), ChainError> {
        if amount == 0 {
            return Ok(());
        }

        let acct_id = acct.get_id();
        let reserved = [
            COMMITTEE_ACCOUNT,
            WITNESS_ACCOUNT,
            RELAXED_COMMITTEE_ACCOUNT,
            NULL_ACCOUNT,
            TEMP_ACCOUNT,
        ];
        if reserved.contains(&acct_id) {
            // The blockchain's accounts do not get cashback; it simply goes to
            // the reserve pool.
            let core_dynamic_id = chain_types::impl_ids::AssetDynamicDataId::default().to_object_id();
            self.modify::<AssetDynamicDataObject, _>(core_dynamic_id, |dynamic| {
                dynamic.current_supply -= amount;
            })?;
            return Ok(());
        }

        let cashback_vb = acct.cashback_vb;
        let statistics_id = acct.statistics.to_object_id();
        let period = self
            .get_global_properties()
            .parameters
            .cashback_vesting_period_seconds;
        let new_vbid = self.deposit_lazy_vesting(
            cashback_vb,
            amount,
            period,
            VestingBalanceType::Cashback,
            acct_id,
            require_vesting,
        )?;

        if let Some(new_vbid) = new_vbid {
            self.modify::<AccountObject, _>(acct_id.to_object_id(), |account| {
                account.cashback_vb = Some(new_vbid);
            })?;
            self.modify::<AccountStatisticsObject, _>(statistics_id, |statistics| {
                statistics.has_cashback_vb = true;
            })?;
        }
        Ok(())
    }

    /// `deposit_witness_pay(wit, amount)`.
    pub fn deposit_witness_pay(
        &mut self,
        wit: &crate::governance::WitnessObject,
        amount: ShareType,
    ) -> Result<(), ChainError> {
        if amount == 0 {
            return Ok(());
        }
        let witness_id = wit.base.id;
        let pay_vb = wit.pay_vb;
        let witness_account = wit.witness_account;
        let vesting_seconds = self
            .get_global_properties()
            .parameters
            .witness_pay_vesting_seconds;
        let new_vbid = self.deposit_lazy_vesting(
            pay_vb,
            amount,
            vesting_seconds,
            VestingBalanceType::Witness,
            witness_account,
            true,
        )?;
        if let Some(new_vbid) = new_vbid {
            self.modify::<crate::governance::WitnessObject, _>(witness_id, |witness| {
                witness.pay_vb = Some(new_vbid);
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::types::ids::AssetId;
    use protocol::types::object_id::ObjectIdType;

    fn core(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    /// A database with the core objects and one account (1.2.0).
    fn test_database() -> Database {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(100);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| {
            asset.symbol = "TEST".to_string();
        })
        .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        db.create::<AccountObject, _>(|account| {
            account.name = "alice".to_string();
        })
        .unwrap();
        db.create::<AccountStatisticsObject, _>(|_| {}).unwrap();
        db
    }

    fn account(db: &Database) -> AccountObject {
        db.get::<AccountObject>(ObjectIdType::new(1, 2, 0).unwrap())
            .unwrap()
            .clone()
    }

    #[test]
    fn missing_balance_is_zero() {
        let db = test_database();
        assert_eq!(
            db.get_balance(AccountId::new(0).unwrap(), AssetId::default())
                .unwrap(),
            core(0)
        );

        let owner = account(&db);
        let asset = db.get::<AssetObject>(AssetId::default().to_object_id()).unwrap().clone();
        assert_eq!(db.get_balance_of(&owner, &asset).unwrap(), core(0));
        assert_eq!(db.to_pretty_string(&core(12)).unwrap(), "12 TEST");
    }

    #[test]
    fn adjust_balance_creates_adds_and_subtracts() {
        let mut db = test_database();
        let alice = AccountId::new(0).unwrap();

        db.adjust_balance(alice, core(10)).unwrap();
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(10));

        // The CORE balance is marked for maintenance.
        let id = db
            .get_secondary_index::<BalancesByAccountIndex>()
            .unwrap()
            .get_account_balance(alice, AssetId::default())
            .unwrap();
        assert!(db.get::<AccountBalanceObject>(id).unwrap().maintenance_flag);

        db.adjust_balance(alice, core(5)).unwrap();
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(15));
        db.adjust_balance(alice, core(-7)).unwrap();
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(8));

        // A zero delta changes nothing.
        db.adjust_balance(alice, core(0)).unwrap();
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(8));

        // A non-core asset balance is not marked.
        let other = AssetId::new(1).unwrap();
        db.adjust_balance(alice, Asset::new(3, other)).unwrap();
        let id = db
            .get_secondary_index::<BalancesByAccountIndex>()
            .unwrap()
            .get_account_balance(alice, other)
            .unwrap();
        assert!(!db.get::<AccountBalanceObject>(id).unwrap().maintenance_flag);
    }

    #[test]
    fn adjust_balance_rejects_overdrafts() {
        let mut db = test_database();
        let alice = AccountId::new(0).unwrap();

        match db.adjust_balance(alice, core(-1)) {
            Err(ChainError::Chain(message)) => {
                assert!(message.contains("Insufficient Balance"), "{message}");
                assert!(message.contains("alice"), "{message}");
            }
            other => panic!("expected an insufficient balance error, got {other:?}"),
        }

        db.adjust_balance(alice, core(5)).unwrap();
        assert!(db.adjust_balance(alice, core(-6)).is_err());
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(5));
    }

    #[test]
    fn adjust_balance_is_undone_with_its_session() {
        let mut db = test_database();
        let alice = AccountId::new(0).unwrap();
        db.adjust_balance(alice, core(10)).unwrap();

        let session = db.start_undo_session(false);
        db.adjust_balance(alice, core(5)).unwrap();
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(15));
        db.undo_session(session).unwrap();
        assert_eq!(db.get_balance(alice, AssetId::default()).unwrap(), core(10));

        // A balance created in the session disappears with it.
        let bob = AccountId::new(1).unwrap();
        let session = db.start_undo_session(false);
        db.adjust_balance(bob, core(4)).unwrap();
        assert_eq!(db.get_balance(bob, AssetId::default()).unwrap(), core(4));
        db.undo_session(session).unwrap();
        assert_eq!(db.get_balance(bob, AssetId::default()).unwrap(), core(0));
    }

    #[test]
    fn market_fee_vesting_balance_deposits() {
        let mut db = test_database();
        let alice = AccountId::new(0).unwrap();
        assert_eq!(
            db.get_market_fee_vesting_balance(alice, AssetId::default()).unwrap(),
            core(0)
        );

        db.deposit_market_fee_vesting_balance(alice, core(10)).unwrap();
        assert_eq!(
            db.get_market_fee_vesting_balance(alice, AssetId::default()).unwrap(),
            core(10)
        );
        // A second deposit accumulates in the same balance.
        db.deposit_market_fee_vesting_balance(alice, core(5)).unwrap();
        assert_eq!(
            db.get_market_fee_vesting_balance(alice, AssetId::default()).unwrap(),
            core(15)
        );
        assert!(db
            .deposit_market_fee_vesting_balance(alice, core(-1))
            .is_err());
    }

    #[test]
    fn lazy_vesting_reuses_a_compatible_balance() {
        let mut db = test_database();
        let alice = AccountId::new(0).unwrap();
        let created = db
            .deposit_lazy_vesting(
                None,
                10,
                60,
                VestingBalanceType::Witness,
                alice,
                true,
            )
            .unwrap()
            .unwrap();
        assert_eq!(created.to_object_id(), ObjectIdType::new(1, 13, 0).unwrap());

        // The same owner and vesting seconds reuse it.
        let none = db
            .deposit_lazy_vesting(
                Some(created),
                5,
                60,
                VestingBalanceType::Witness,
                alice,
                true,
            )
            .unwrap();
        assert!(none.is_none());
        let vbo = db.get::<VestingBalanceObject>(created.to_object_id()).unwrap();
        assert_eq!(vbo.balance, core(15));

        // A different vesting period creates a second balance.
        let second = db
            .deposit_lazy_vesting(
                Some(created),
                5,
                120,
                VestingBalanceType::Witness,
                alice,
                true,
            )
            .unwrap()
            .unwrap();
        assert_ne!(second, created);

        // Zero amounts do nothing.
        assert!(db
            .deposit_lazy_vesting(None, 0, 60, VestingBalanceType::Witness, alice, true)
            .unwrap()
            .is_none());
    }

    #[test]
    fn lazy_vesting_marked_vested_starts_fully_earned() {
        let mut db = test_database();
        let alice = AccountId::new(0).unwrap();
        let id = db
            .deposit_lazy_vesting(
                None,
                10,
                60,
                VestingBalanceType::Cashback,
                alice,
                false,
            )
            .unwrap()
            .unwrap();
        let vbo = db.get::<VestingBalanceObject>(id.to_object_id()).unwrap();
        match &vbo.policy {
            VestingPolicy::Cdd(policy) => {
                assert_eq!(policy.coin_seconds_earned, Uint128::new(600));
            }
            other => panic!("expected a CDD policy, got {other:?}"),
        }
        // Fully earned at once, so everything is withdrawable.
        assert_eq!(vbo.get_allowed_withdraw(TimePointSec::new(100)), core(10));
    }

    #[test]
    fn cashback_for_reserved_accounts_goes_to_the_reserve_pool() {
        let mut db = test_database();
        let core_dynamic_id = chain_types::impl_ids::AssetDynamicDataId::default().to_object_id();
        db.modify::<AssetDynamicDataObject, _>(core_dynamic_id, |dynamic| {
            dynamic.current_supply = 100;
        })
        .unwrap();

        // The reserved accounts are the fixed special ids; no account object
        // needs to exist for the reserve-pool branch.
        let mut committee = AccountObject::default();
        committee.base.id = COMMITTEE_ACCOUNT.to_object_id();
        committee.name = "committee".to_string();
        db.deposit_cashback(&committee, 10, true).unwrap();
        assert_eq!(
            db.get::<AssetDynamicDataObject>(core_dynamic_id).unwrap().current_supply,
            90
        );
        // No vesting balance was created.
        assert_eq!(
            db.get_index_type::<crate::vesting::VestingBalanceIndex>()
                .unwrap()
                .indices()
                .len(),
            0
        );
    }

    /// Insert an account and its statistics at an explicit instance.
    fn insert_account(db: &mut Database, instance: u64, name: &str) -> AccountObject {
        let mut account = AccountObject::default();
        account.base.id = ObjectIdType::new(1, 2, instance).unwrap();
        account.name = name.to_string();
        account.statistics =
            chain_types::impl_ids::AccountStatisticsId::new(instance).unwrap();
        db.insert(Box::new(account.clone())).unwrap();
        let mut statistics = AccountStatisticsObject::default();
        statistics.base.id = ObjectIdType::new(2, 6, instance).unwrap();
        statistics.owner = AccountId::new(instance).unwrap();
        statistics.name = name.to_string();
        db.insert(Box::new(statistics)).unwrap();
        account
    }

    #[test]
    fn cashback_for_normal_accounts_creates_a_vesting_balance() {
        let mut db = test_database();
        // Instance 10 is past the reserved accounts (1.2.0 - 1.2.5).
        let alice = insert_account(&mut db, 10, "alice10");
        db.deposit_cashback(&alice, 10, true).unwrap();

        let alice_id = alice.get_id();
        let updated = db.get::<AccountObject>(alice_id.to_object_id()).unwrap().clone();
        assert!(updated.cashback_vb.is_some());
        let statistics = db
            .get::<AccountStatisticsObject>(updated.statistics.to_object_id())
            .unwrap();
        assert!(statistics.has_cashback_vb);

        // The vesting balance belongs to the cashback type.
        let vbo = db
            .get::<VestingBalanceObject>(updated.cashback_vb.unwrap().to_object_id())
            .unwrap();
        assert_eq!(vbo.balance_type, VestingBalanceType::Cashback);
        assert_eq!(vbo.owner, alice_id);
        assert_eq!(vbo.balance, core(10));
    }

    #[test]
    fn witness_pay_creates_and_reuses_a_vesting_balance() {
        let mut db = test_database();
        let witness_id = db
            .create::<crate::governance::WitnessObject, _>(|witness| {
                witness.witness_account = AccountId::new(0).unwrap();
                witness.vote_id = protocol::auth::vote::VoteIdType::with_type(
                    protocol::auth::vote::VoteType::Witness,
                    0,
                );
            })
            .unwrap();
        let witness = db
            .get::<crate::governance::WitnessObject>(witness_id)
            .unwrap()
            .clone();

        db.deposit_witness_pay(&witness, 10).unwrap();
        let witness = db
            .get::<crate::governance::WitnessObject>(witness_id)
            .unwrap()
            .clone();
        let pay_vb = witness.pay_vb.expect("a vesting balance was created");
        assert_eq!(
            db.get::<VestingBalanceObject>(pay_vb.to_object_id())
                .unwrap()
                .balance,
            core(10)
        );

        db.deposit_witness_pay(&witness, 5).unwrap();
        assert_eq!(
            db.get::<VestingBalanceObject>(pay_vb.to_object_id())
                .unwrap()
                .balance,
            core(15)
        );
    }
}
