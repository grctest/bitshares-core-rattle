//! Account evaluators, port of `libraries/chain/account_evaluator.cpp`.
//!
//! The C++ `account_create` creates the statistics object inside the account
//! creation lambda. The object database cannot be borrowed twice, so this port
//! creates the account first, then its statistics object, then sets the
//! account's `statistics` id; the object ids come out in the same order.

use protocol::asset::asset::Asset;
use protocol::auth::account::{
    AccountCreateOperation, AccountOptions, AccountUpdateOperation, AccountUpgradeOperation,
    AccountWhitelistOperation,
};
use protocol::core::base::{OperationResult, VoidResult};
use protocol::core::operations::Operation;
use protocol::types::config::{DEFAULT_MAX_BUYBACK_MARKETS, HUNDRED_PERCENT};
use protocol::types::ids::{AccountId, AssetId};
use protocol::auth::vote::VoteType;

use crate::account::{cut_fee, AccountObject, AccountStatisticsObject};
use crate::asset::AssetObject;
use crate::database::{ChainError, Database};
use crate::db_init::{OperationEvaluator, TransactionEvaluationState};
use crate::evaluator::{
    calculate_fee_for_operation, check_fee, convert_fee, debit_fee, pay_fee, prepare_fee,
    ChainOperationFee,
};
use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
use crate::governance::{CommitteeMemberIndex, WitnessIndex, WorkerIndex};
use crate::hardfork::{
    hardfork_453_time, hardfork_607_time, hardfork_613_time, hardfork_core_143_time,
};
use crate::helpers::TimePointSec;
use crate::vesting::{add_seconds, seconds_between};
use crate::misc::SpecialAuthorityObject;
use crate::special_authority_evaluation::evaluate_special_authority;

crate::chain_op_fee_result!(AccountCreateOperation, 5, protocol::auth::account::AccountCreateFeeParams);
crate::chain_op_fee_result!(AccountUpdateOperation, 6, protocol::auth::account::AccountUpdateFeeParams);
crate::chain_op_fee_value!(AccountUpgradeOperation, 8, protocol::auth::account::AccountUpgradeFeeParams);

// `account_whitelist`'s fee parameter is the plain base fee.
impl ChainOperationFee for AccountWhitelistOperation {
    type Params = protocol::auth::account::AccountWhitelistFeeParams;
    const OPERATION_TAG: u64 = 7;

    fn calculate(
        &self,
        params: &Self::Params,
    ) -> Result<crate::helpers::ShareType, fc_base::exception::Exception> {
        Ok(params.fee)
    }
}

/// `verify_authority_accounts(db, a)`.
fn verify_authority_accounts(
    db: &Database,
    authority: &protocol::auth::authority::Authority,
    max_auth_code: i64,
    not_found_code: i64,
) -> Result<(), ChainError> {
    let chain_params = &db.get_global_properties().parameters;
    if !(authority.num_auths() <= u32::from(chain_params.maximum_authority_membership)) {
        return Err(crate::database::graphene_error(
            max_auth_code,
            "Maximum authority membership exceeded",
        ));
    }
    for (account, _) in authority.account_auths.iter() {
        if db.find_object(account.to_object_id()).is_none() {
            return Err(crate::database::graphene_error(
                not_found_code,
                format!("Account {account} specified in authority does not exist"),
            ));
        }
    }
    Ok(())
}

/// `verify_account_votes(db, options)`.
fn verify_account_votes(db: &Database, options: &AccountOptions) -> Result<(), ChainError> {
    let gpo = db.get_global_properties();
    let chain_params = &gpo.parameters;
    if !(options.num_witness <= chain_params.maximum_witness_count) {
        return Err(ChainError::Chain(format!(
            "Voted for more witnesses than currently allowed ({})",
            chain_params.maximum_witness_count
        )));
    }
    if !(options.num_committee <= chain_params.maximum_committee_count) {
        return Err(ChainError::Chain(format!(
            "Voted for more committee members than currently allowed ({})",
            chain_params.maximum_committee_count
        )));
    }
    if db.find_object(options.voting_account.to_object_id()).is_none() {
        return Err(ChainError::Chain(
            "Invalid proxy account specified.".to_string(),
        ));
    }

    let max_vote_id = gpo.next_available_vote_id;
    let mut has_worker_votes = false;
    for id in options.votes.iter() {
        if !(id.instance() < max_vote_id) {
            return Err(ChainError::Chain(format!(
                "Can not vote for {id} which does not exist."
            )));
        }
        if id.type_() == VoteType::Worker.value() {
            has_worker_votes = true;
        }
    }

    let head_time = db.head_block_time();
    if has_worker_votes && head_time >= hardfork_607_time() {
        let index = db.get_index_type::<WorkerIndex>()?;
        for id in options.votes.iter() {
            if id.type_() == VoteType::Worker.value()
                && index.indices().by_vote_against.find(id).is_some()
            {
                return Err(ChainError::Chain(
                    "Can no longer vote against a worker.".to_string(),
                ));
            }
        }
    }
    if head_time >= hardfork_core_143_time() {
        let worker_index = db.get_index_type::<WorkerIndex>()?;
        let committee_index = db.get_index_type::<CommitteeMemberIndex>()?;
        let witness_index = db.get_index_type::<WitnessIndex>()?;
        for id in options.votes.iter() {
            match id.type_() {
                value if value == VoteType::Committee.value() => {
                    if committee_index.indices().by_vote_id.find(id).is_none() {
                        return Err(ChainError::Chain(format!(
                            "Can not vote for {id} which does not exist."
                        )));
                    }
                }
                value if value == VoteType::Witness.value() => {
                    if witness_index.indices().by_vote_id.find(id).is_none() {
                        return Err(ChainError::Chain(format!(
                            "Can not vote for {id} which does not exist."
                        )));
                    }
                }
                value if value == VoteType::Worker.value() => {
                    if worker_index.indices().by_vote_for.find(id).is_none() {
                        return Err(ChainError::Chain(format!(
                            "Can not vote for {id} which does not exist."
                        )));
                    }
                }
                _ => {
                    return Err(ChainError::Chain(format!("Invalid Vote Type: {id}")));
                }
            }
        }
    }
    Ok(())
}

/// `evaluate_buyback_account_options(db, bbo)` from `buyback.cpp`.
fn evaluate_buyback_account_options(
    db: &Database,
    options: &protocol::auth::account::BuybackAccountOptions,
) -> Result<(), ChainError> {
    let asset = db.get::<AssetObject>(options.asset_to_buy.to_object_id())?;
    if asset.issuer != options.asset_to_buy_issuer {
        return Err(ChainError::Graphene(
            chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::ACCOUNT_CREATE_BUYBACK_INCORRECT_ISSUER,
                "Incorrect asset issuer specified in buyback_account_options",
            ),
        ));
    }
    if asset.buyback_account.is_some() {
        return Err(ChainError::Graphene(
            chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::ACCOUNT_CREATE_BUYBACK_ALREADY_EXISTS,
                "Cannot create buyback for asset which already has buyback",
            ),
        ));
    }
    if !((options.markets.len() as u32) < DEFAULT_MAX_BUYBACK_MARKETS) {
        return Err(ChainError::Graphene(
            chain_types::exceptions::GrapheneException::new(
                chain_types::exceptions::ACCOUNT_CREATE_BUYBACK_TOO_MANY_MARKETS,
                "Too many buyback markets",
            ),
        ));
    }
    Ok(())
}

/// `account_statistics_object::process_fees(a, d)`.
fn process_fees(db: &mut Database, account_id: AccountId) -> Result<(), ChainError> {
    let statistics_id = db.get_account_stats_by_owner(account_id).base.id;
    let statistics = db.get::<AccountStatisticsObject>(statistics_id)?.clone();
    if statistics.pending_fees <= 0 && statistics.pending_vested_fees <= 0 {
        return Ok(());
    }

    let pay_out_fees = |db: &mut Database,
                        account_id: AccountId,
                        core_fee_total: crate::helpers::ShareType,
                        require_vesting: bool|
     -> Result<(), ChainError> {
        // Check the referrer -- if he's no longer a member, pay to the
        // lifetime referrer instead.
        let account = db.get::<AccountObject>(account_id.to_object_id())?.clone();
        let referrer = db.get::<AccountObject>(account.referrer.to_object_id())?.clone();
        if referrer.is_basic_account(db.head_block_time()) {
            db.modify::<AccountObject, _>(account_id.to_object_id(), |account| {
                account.referrer = account.lifetime_referrer;
            })?;
        }
        let account = db.get::<AccountObject>(account_id.to_object_id())?.clone();

        let network_cut = cut_fee(core_fee_total, account.network_fee_percentage);
        assert!(network_cut <= core_fee_total);
        let lifetime_cut = cut_fee(core_fee_total, account.lifetime_referrer_fee_percentage);
        let referral = core_fee_total - network_cut - lifetime_cut;

        {
            let core = db.get_core_dynamic_data().base.id;
            db.modify::<crate::asset::AssetDynamicDataObject, _>(core, |dynamic| {
                dynamic.accumulated_fees += network_cut;
            })?;
        }

        let referrer_cut = cut_fee(referral, account.referrer_rewards_percentage);
        let registrar_cut = referral - referrer_cut;

        let lifetime_referrer = db.get::<AccountObject>(account.lifetime_referrer.to_object_id())?.clone();
        db.deposit_cashback(&lifetime_referrer, lifetime_cut, require_vesting)?;
        let referrer = db.get::<AccountObject>(account.referrer.to_object_id())?.clone();
        db.deposit_cashback(&referrer, referrer_cut, require_vesting)?;
        let registrar = db.get::<AccountObject>(account.registrar.to_object_id())?.clone();
        db.deposit_cashback(&registrar, registrar_cut, require_vesting)?;

        assert!(
            referrer_cut + registrar_cut + network_cut + lifetime_cut == core_fee_total
        );
        Ok(())
    };

    pay_out_fees(db, account_id, statistics.pending_fees, true)?;
    pay_out_fees(db, account_id, statistics.pending_vested_fees, false)?;

    let total = statistics.pending_fees + statistics.pending_vested_fees;
    db.modify::<AccountStatisticsObject, _>(statistics_id, |statistics| {
        statistics.lifetime_fees_paid += total;
        statistics.pending_fees = 0;
        statistics.pending_vested_fees = 0;
    })?;
    Ok(())
}

/// The `OperationEvaluator` of `account_create_evaluator`.
pub struct AccountCreateEvaluator;

impl OperationEvaluator for AccountCreateEvaluator {
    fn operation_type(&self) -> u64 {
        5 // account_create
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AccountCreate(op) = op else {
            return Err(ChainError::Chain(
                "account_create evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let payer = db.get::<AccountObject>(fee_state.fee_paying_account.to_object_id())?;
        if !payer.is_lifetime_member() {
            return Err(ChainError::Chain(
                "Only Lifetime members may register an account.".to_string(),
            ));
        }
        let referrer = db.get::<AccountObject>(op.referrer.to_object_id())?;
        if !referrer.is_member(db.head_block_time()) {
            return Err(ChainError::Chain(
                "The referrer must be either a lifetime or annual subscriber.".to_string(),
            ));
        }
        verify_authority_accounts(db, &op.owner, chain_types::exceptions::ACCOUNT_CREATE_MAX_AUTH_EXCEEDED, chain_types::exceptions::ACCOUNT_CREATE_AUTH_ACCOUNT_NOT_FOUND)?;
        verify_authority_accounts(db, &op.active, chain_types::exceptions::ACCOUNT_CREATE_MAX_AUTH_EXCEEDED, chain_types::exceptions::ACCOUNT_CREATE_AUTH_ACCOUNT_NOT_FOUND)?;
        if let Some(authority) = &op.extensions.value.owner_special_authority {
            evaluate_special_authority(db, authority)?;
        }
        if let Some(authority) = &op.extensions.value.active_special_authority {
            evaluate_special_authority(db, authority)?;
        }
        if let Some(options) = &op.extensions.value.buyback_options {
            evaluate_buyback_account_options(db, options)?;
        }
        verify_account_votes(db, &op.options)?;

        if !op.name.is_empty() {
            let index = db.get_index_type::<crate::account::AccountIndex>()?;
            if index.indices().by_name.find(&op.name).is_some() {
                return Err(ChainError::Chain(format!(
                    "Account '{}' already exists.",
                    op.name
                )));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let mut referrer_percent = op.referrer_percent;
        let has_small_percent = db.head_block_time() <= hardfork_453_time()
            && op.referrer != op.registrar
            && op.referrer_percent != 0
            && op.referrer_percent <= 0x100;
        if has_small_percent {
            referrer_percent = referrer_percent.wrapping_mul(100);
            if referrer_percent > HUNDRED_PERCENT as u16 {
                referrer_percent = HUNDRED_PERCENT as u16;
            }
        }

        let global_properties = db.get_global_properties().clone();
        let lifetime_referrer =
            db.get::<AccountObject>(op.referrer.to_object_id())?.lifetime_referrer;
        let params = &global_properties.parameters;

        let registrar = op.registrar;
        let referrer = op.referrer;
        let name = op.name.clone();
        let owner = op.owner.clone();
        let active = op.active.clone();
        let options = op.options.clone();
        let network_fee_percentage = params.network_percent_of_fee;
        let lifetime_referrer_fee_percentage = params.lifetime_referrer_percent_of_fee;
        let num_committee_voted = options.num_committee_voted();
        let is_voting = options.is_voting();
        let creation_block_num = db.current_block_num;
        let creation_time = db.current_block_time;
        let account_id = db.create::<AccountObject, _>(|object| {
            object.registrar = registrar;
            object.referrer = referrer;
            object.lifetime_referrer = lifetime_referrer;
            object.network_fee_percentage = network_fee_percentage;
            object.lifetime_referrer_fee_percentage = lifetime_referrer_fee_percentage;
            object.referrer_rewards_percentage = referrer_percent;
            object.name = name;
            object.owner = owner;
            object.active = active;
            object.options = options;
            object.num_committee_voted = num_committee_voted;
            object.creation_block_num = creation_block_num;
            object.creation_time = creation_time;
        })?;

        let account_name = db.get::<AccountObject>(account_id)?.name.clone();
        let statistics_id = db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = AccountId::from_object_id(account_id).expect("an account id fits");
            statistics.name = account_name;
            statistics.is_voting = is_voting;
        })?;
        let statistics_id =
            chain_types::impl_ids::AccountStatisticsId::from_object_id(statistics_id)
                .expect("an account statistics id fits");
        db.modify::<AccountObject, _>(account_id, |object| {
            object.statistics = statistics_id;
        })?;

        if let Some(authority) = &op.extensions.value.owner_special_authority {
            let authority = authority.clone();
            db.modify::<AccountObject, _>(account_id, |object| {
                object.owner_special_authority = authority;
            })?;
        }
        if let Some(authority) = &op.extensions.value.active_special_authority {
            let authority = authority.clone();
            db.modify::<AccountObject, _>(account_id, |object| {
                object.active_special_authority = authority;
            })?;
        }
        if let Some(options) = &op.extensions.value.buyback_options {
            let mut allowed = options.markets.clone();
            allowed.insert(options.asset_to_buy);
            db.modify::<AccountObject, _>(account_id, |object| {
                object.allowed_assets = Some(allowed);
            })?;
        }

        let dynamic_id = DynamicGlobalPropertyObject::default().base.id;
        db.modify::<DynamicGlobalPropertyObject, _>(dynamic_id, |dynamic| {
            dynamic.accounts_registered_this_interval =
                dynamic.accounts_registered_this_interval.wrapping_add(1);
        })?;
        // Scale the registration fee up when another `accounts_per_fee_scale`
        // accounts have been registered in this maintenance interval.
        let registered = db
            .get_dynamic_global_properties()
            .accounts_registered_this_interval;
        let (per_scale, bitshifts) = {
            let parameters = &db.get_global_properties().parameters;
            (
                parameters.accounts_per_fee_scale,
                parameters.account_fee_scale_bitshifts,
            )
        };
        // The C++ divides by `accounts_per_fee_scale` without a check (UB when
        // zero); skip the scaling instead.
        if per_scale != 0 && registered % u32::from(per_scale) == 0 && bitshifts != 0 {
            let global_id = GlobalPropertyObject::default().base.id;
            db.modify::<GlobalPropertyObject, _>(global_id, |global| {
                crate::evaluator::shift_account_create_basic_fee(
                    global.parameters.get_mutable_fees(),
                    u32::from(bitshifts),
                    true,
                );
            })?;
        }

        if op.extensions.value.owner_special_authority.is_some()
            || op.extensions.value.active_special_authority.is_some()
        {
            db.create::<SpecialAuthorityObject, _>(|object| {
                object.account = AccountId::from_object_id(account_id).expect("an account id fits");
            })?;
        }
        if let Some(options) = &op.extensions.value.buyback_options {
            let asset_to_buy = options.asset_to_buy;
            db.create::<crate::misc::BuybackObject, _>(|object| {
                object.asset_to_buy = asset_to_buy;
            })?;
            db.modify::<AssetObject, _>(asset_to_buy.to_object_id(), |asset| {
                asset.buyback_account = Some(AccountId::from_object_id(account_id).expect("an account id fits"));
            })?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::ObjectId(account_id))
    }
}

/// The `OperationEvaluator` of `account_update_evaluator`.
pub struct AccountUpdateEvaluator;

impl OperationEvaluator for AccountUpdateEvaluator {
    fn operation_type(&self) -> u64 {
        6 // account_update
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AccountUpdate(op) = op else {
            return Err(ChainError::Chain(
                "account_update evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        if let Some(owner) = &op.owner {
            verify_authority_accounts(db, owner, chain_types::exceptions::ACCOUNT_UPDATE_MAX_AUTH_EXCEEDED, chain_types::exceptions::ACCOUNT_UPDATE_AUTH_ACCOUNT_NOT_FOUND)?;
        }
        if let Some(active) = &op.active {
            verify_authority_accounts(db, active, chain_types::exceptions::ACCOUNT_UPDATE_MAX_AUTH_EXCEEDED, chain_types::exceptions::ACCOUNT_UPDATE_AUTH_ACCOUNT_NOT_FOUND)?;
        }
        if let Some(authority) = &op.extensions.value.owner_special_authority {
            evaluate_special_authority(db, authority)?;
        }
        if let Some(authority) = &op.extensions.value.active_special_authority {
            evaluate_special_authority(db, authority)?;
        }
        let account_id = op.account.to_object_id();
        db.get::<AccountObject>(account_id)?;
        if let Some(options) = &op.new_options {
            verify_account_votes(db, options)?;
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let account = db.get::<AccountObject>(account_id)?.clone();
        let sa_before = account.has_special_authority();

        if let Some(options) = &op.new_options {
            if options.voting_account != account.options.voting_account
                || options.votes != account.options.votes
            {
                let statistics_id = account.statistics.to_object_id();
                let is_voting = options.is_voting();
                let head_time = db.head_block_time();
                db.modify::<AccountStatisticsObject, _>(statistics_id, |statistics| {
                    statistics.is_voting = is_voting;
                    statistics.last_vote_time = head_time;
                })?;
            }
        }

        db.modify::<AccountObject, _>(account_id, |account| {
            if let Some(owner) = &op.owner {
                account.owner = owner.clone();
                account.top_n_control_flags = 0;
            }
            if let Some(active) = &op.active {
                account.active = active.clone();
                account.top_n_control_flags = 0;
            }
            if let Some(options) = &op.new_options {
                account.options = options.clone();
                account.num_committee_voted = account.options.num_committee_voted();
            }
            if let Some(authority) = &op.extensions.value.owner_special_authority {
                account.owner_special_authority = authority.clone();
                account.top_n_control_flags = 0;
            }
            if let Some(authority) = &op.extensions.value.active_special_authority {
                account.active_special_authority = authority.clone();
                account.top_n_control_flags = 0;
            }
        })?;

        let sa_after = db.get::<AccountObject>(account_id)?.has_special_authority();
        if sa_before && !sa_after {
            let sa_id = {
                let index = db.get_index_type::<crate::misc::SpecialAuthorityIndex>()?;
                *index
                    .indices()
                    .by_account
                    .find(&op.account)
                    .expect("the special authority is indexed by account")
            };
            db.remove(sa_id)?;
        } else if !sa_before && sa_after {
            db.create::<SpecialAuthorityObject, _>(|object| {
                object.account = op.account;
            })?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `account_whitelist_evaluator`.
pub struct AccountWhitelistEvaluator;

impl OperationEvaluator for AccountWhitelistEvaluator {
    fn operation_type(&self) -> u64 {
        7 // account_whitelist
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AccountWhitelist(op) = op else {
            return Err(ChainError::Chain(
                "account_whitelist evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let listed_id = op.account_to_list.to_object_id();
        db.get::<AccountObject>(listed_id)?;
        if !db
            .get_global_properties()
            .parameters
            .allow_non_member_whitelists
        {
            let authorizing = db.get::<AccountObject>(op.authorizing_account.to_object_id())?;
            if !authorizing.is_lifetime_member() {
                return Err(ChainError::Chain(
                    "The authorizing account must be a lifetime member.".to_string(),
                ));
            }
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let white = op.new_listing
            & protocol::auth::account::AccountListing::WhiteListed.value()
            != 0;
        let black = op.new_listing
            & protocol::auth::account::AccountListing::BlackListed.value()
            != 0;
        let authorizing = op.authorizing_account;
        let listed = op.account_to_list;
        db.modify::<AccountObject, _>(listed_id, |account| {
            if white {
                account.whitelisting_accounts.insert(authorizing);
            } else {
                account.whitelisting_accounts.remove(&authorizing);
            }
            if black {
                account.blacklisting_accounts.insert(authorizing);
            } else {
                account.blacklisting_accounts.remove(&authorizing);
            }
        })?;
        db.modify::<AccountObject, _>(authorizing.to_object_id(), |account| {
            if white {
                account.whitelisted_accounts.insert(listed);
            } else {
                account.whitelisted_accounts.remove(&listed);
            }
            if black {
                account.blacklisted_accounts.insert(listed);
            } else {
                account.blacklisted_accounts.remove(&listed);
            }
        })?;

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

/// The `OperationEvaluator` of `account_upgrade_evaluator`.
pub struct AccountUpgradeEvaluator;

impl OperationEvaluator for AccountUpgradeEvaluator {
    fn operation_type(&self) -> u64 {
        8 // account_upgrade
    }

    fn evaluate(
        &self,
        db: &mut Database,
        eval_state: &mut TransactionEvaluationState<'_>,
        op: &Operation,
        apply: bool,
    ) -> Result<OperationResult, ChainError> {
        let Operation::AccountUpgrade(op) = op else {
            return Err(ChainError::Chain(
                "account_upgrade evaluator got another operation".to_string(),
            ));
        };
        let fee_state = prepare_fee(db, op.fee_payer(), crate::evaluator::convert_asset(&op.fee)?)?;
        check_fee(eval_state, fee_state.core_fee_paid, || {
            calculate_fee_for_operation(db, op)
        })?;

        // do_evaluate
        let account_id = op.account_to_upgrade.to_object_id();
        let account = db.get::<AccountObject>(account_id)?;
        if account.is_lifetime_member() {
            return Err(ChainError::assert("account is already a lifetime member"));
        }

        if !apply {
            return Ok(OperationResult::Void(VoidResult));
        }

        convert_fee(db, &fee_state)?;
        pay_fee(db, fee_state.fee_paying_account, fee_state.core_fee_paid)?;

        // do_apply
        let upgrade_to_lifetime_member = op.upgrade_to_lifetime_member;
        let account_id_typed = op.account_to_upgrade;
        let head_time = db.head_block_time();
        if upgrade_to_lifetime_member {
            // Upgrade to lifetime member.
            process_fees(db, account_id_typed)?;
            db.modify::<AccountObject, _>(account_id, |account| {
                account.membership_expiration_date = TimePointSec::new(u32::MAX);
                account.referrer = account_id_typed;
                account.registrar = account_id_typed;
                account.lifetime_referrer = account_id_typed;
                account.lifetime_referrer_fee_percentage =
                    (HUNDRED_PERCENT as u16) - account.network_fee_percentage;
            })?;
        } else if db.get::<AccountObject>(account_id)?.is_annual_member(head_time) {
            // Renew an annual subscription that's still in effect.
            if head_time > hardfork_613_time() {
                return Err(ChainError::assert("annual membership is deprecated"));
            }
            let expiration = db.get::<AccountObject>(account_id)?.membership_expiration_date;
            if !(seconds_between(expiration, head_time) < 315_360_000) {
                return Err(ChainError::assert(
                    "May not extend annual membership more than a decade into the future.",
                ));
            }
            db.modify::<AccountObject, _>(account_id, |account| {
                account.membership_expiration_date =
                    add_seconds(account.membership_expiration_date, 365 * 86_400);
            })?;
        } else {
            // Upgrade from basic account.
            if head_time > hardfork_613_time() {
                return Err(ChainError::assert("annual membership is deprecated"));
            }
            process_fees(db, account_id_typed)?;
            assert!(db.get::<AccountObject>(account_id)?.is_basic_account(head_time));
            db.modify::<AccountObject, _>(account_id, |account| {
                account.referrer = account_id_typed;
                account.membership_expiration_date = add_seconds(head_time, 365 * 86_400);
            })?;
        }

        debit_fee(db, op.fee_payer(), &fee_state)?;
        Ok(OperationResult::Void(VoidResult))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::AccountStatisticsObject;
    use crate::asset::{AssetDynamicDataObject, AssetObject};
    use crate::global::{DynamicGlobalPropertyObject, GlobalPropertyObject};
    use protocol::types::ids::AssetId;
    use protocol::types::object_id::ObjectIdType;

    fn fixture() -> (Database, AccountId) {
        let mut db = Database::new();
        db.create::<GlobalPropertyObject, _>(|_| {}).unwrap();
        db.create::<DynamicGlobalPropertyObject, _>(|dynamic| {
            dynamic.time = TimePointSec::new(1_600_000_000);
        })
        .unwrap();
        db.create::<AssetObject, _>(|asset| asset.symbol = "CORE".to_string())
            .unwrap();
        db.create::<AssetDynamicDataObject, _>(|_| {}).unwrap();
        let account = db
            .create::<AccountObject, _>(|object| {
                object.name = "registrar".to_string();
                object.membership_expiration_date = TimePointSec::new(u32::MAX);
            })
            .unwrap();
        let account_id = AccountId::from_object_id(account).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account_id;
            statistics.name = "registrar".to_string();
        })
        .unwrap();
        let stats_id =
            chain_types::impl_ids::AccountStatisticsId::new(account_id.instance).unwrap();
        db.modify::<AccountObject, _>(account, |object| {
            object.statistics = stats_id;
        })
        .unwrap();
        (db, account_id)
    }

    fn eval_state<'a>() -> TransactionEvaluationState<'a> {
        let mut state = TransactionEvaluationState::new();
        state.skip_fee_schedule_check = true;
        state
    }

    #[test]
    fn create_registers_the_account_and_its_statistics() {
        let (mut db, registrar) = fixture();
        let op = AccountCreateOperation {
            fee: Default::default(),
            registrar,
            referrer: registrar,
            referrer_percent: 0,
            name: "alice".to_string(),
            owner: Default::default(),
            active: Default::default(),
            options: AccountOptions {
                voting_account: registrar,
                ..Default::default()
            },
            extensions: Default::default(),
        };
        let mut state = eval_state();
        let result = AccountCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountCreate(op), true)
            .unwrap();
        let OperationResult::ObjectId(id) = result else {
            panic!("expected an object id");
        };
        let account = db.get::<AccountObject>(id).unwrap();
        assert_eq!(account.name, "alice");
        assert_eq!(account.lifetime_referrer, registrar);
        let stats = db.get_account_stats_by_owner(AccountId::from_object_id(id).unwrap());
        assert_eq!(stats.name, "alice");
        assert_eq!(
            db.get_dynamic_global_properties().accounts_registered_this_interval,
            1
        );
    }

    #[test]
    fn create_scales_the_registration_fee_at_the_boundary() {
        use protocol::asset::fee_schedule::FeeParameters;
        use protocol::auth::account::AccountCreateFeeParams;

        let (mut db, registrar) = fixture();
        let gpo_id = ObjectIdType::new(2, 0, 0).unwrap();
        db.modify::<GlobalPropertyObject, _>(gpo_id, |global| {
            global.parameters.accounts_per_fee_scale = 2;
            global.parameters.account_fee_scale_bitshifts = 4;
            global.parameters.current_fees.parameters.insert(
                FeeParameters::AccountCreate(AccountCreateFeeParams {
                    basic_fee: 100,
                    premium_fee: 0,
                    price_per_kbyte: 0,
                }),
            );
        })
        .unwrap();
        // One account already registered: the next one reaches the boundary.
        db.modify::<DynamicGlobalPropertyObject, _>(ObjectIdType::new(2, 1, 0).unwrap(), |dynamic| {
            dynamic.accounts_registered_this_interval = 1;
        })
        .unwrap();

        let build = |name: &str| AccountCreateOperation {
            fee: Default::default(),
            registrar,
            referrer: registrar,
            referrer_percent: 0,
            name: name.to_string(),
            owner: Default::default(),
            active: Default::default(),
            options: AccountOptions {
                voting_account: registrar,
                ..Default::default()
            },
            extensions: Default::default(),
        };

        let mut state = eval_state();
        AccountCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountCreate(build("alice")), true)
            .unwrap();
        assert_eq!(
            db.get_dynamic_global_properties().accounts_registered_this_interval,
            2
        );
        assert_eq!(
            db.current_fee_schedule()
                .get::<AccountCreateFeeParams>()
                .unwrap()
                .basic_fee,
            100 << 4
        );

        // The next account is not on a boundary: the fee stays.
        let mut state = eval_state();
        AccountCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountCreate(build("bob")), true)
            .unwrap();
        assert_eq!(
            db.current_fee_schedule()
                .get::<AccountCreateFeeParams>()
                .unwrap()
                .basic_fee,
            100 << 4
        );
    }

    #[test]
    fn create_rejects_a_duplicate_name() {
        let (mut db, registrar) = fixture();
        let build = |name: &str| AccountCreateOperation {
            fee: Default::default(),
            registrar,
            referrer: registrar,
            referrer_percent: 0,
            name: name.to_string(),
            owner: Default::default(),
            active: Default::default(),
            options: AccountOptions {
                voting_account: registrar,
                ..Default::default()
            },
            extensions: Default::default(),
        };
        let mut state = eval_state();
        AccountCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountCreate(build("dup")), true)
            .unwrap();
        let mut state = eval_state();
        assert!(AccountCreateEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountCreate(build("dup")), true)
            .is_err());
    }

    #[test]
    fn whitelist_uses_the_fee_schedule_not_the_attached_fee() {
        use protocol::asset::fee_schedule::FeeParameters;
        use protocol::auth::account::{
            AccountListing, AccountWhitelistFeeParams, AccountWhitelistOperation,
        };

        let (mut db, authorizing) = fixture();
        let listed_object = db
            .create::<AccountObject, _>(|object| object.name = "listed".to_string())
            .unwrap();
        let listed = AccountId::from_object_id(listed_object).unwrap();
        db.adjust_balance(
            authorizing,
            protocol::asset::asset::Asset::new(1000, AssetId::default()),
        )
        .unwrap();
        db.modify::<GlobalPropertyObject, _>(ObjectIdType::new(2, 0, 0).unwrap(), |global| {
            global.parameters.current_fees.parameters.insert(
                FeeParameters::AccountWhitelist(AccountWhitelistFeeParams { fee: 200 }),
            );
        })
        .unwrap();

        let mut op = AccountWhitelistOperation {
            fee: protocol::auth::compat::Asset {
                amount: 100,
                asset_id: AssetId::default(),
            },
            authorizing_account: authorizing,
            account_to_list: listed,
            new_listing: AccountListing::WhiteListed.value(),
            extensions: Default::default(),
        };
        // The attached fee is below the schedule's: rejected.
        let mut state = TransactionEvaluationState::new();
        assert!(AccountWhitelistEvaluator
            .evaluate(
                &mut db,
                &mut state,
                &Operation::AccountWhitelist(op.clone()),
                false
            )
            .is_err());

        // Matching the schedule: accepted.
        op.fee.amount = 200;
        let mut state = TransactionEvaluationState::new();
        AccountWhitelistEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountWhitelist(op), true)
            .unwrap();
    }

    #[test]
    fn upgrade_to_lifetime_member() {
        let (mut db, registrar) = fixture();
        let account_id = db
            .create::<AccountObject, _>(|object| {
                object.name = "basic".to_string();
                object.membership_expiration_date = TimePointSec::new(0);
            })
            .unwrap();
        let account = AccountId::from_object_id(account_id).unwrap();
        db.create::<AccountStatisticsObject, _>(|statistics| {
            statistics.owner = account;
            statistics.name = "basic".to_string();
        })
        .unwrap();
        let stats_id =
            chain_types::impl_ids::AccountStatisticsId::new(account.instance).unwrap();
        db.modify::<AccountObject, _>(account_id, |object| {
            object.statistics = stats_id;
        })
        .unwrap();

        let op = AccountUpgradeOperation {
            fee: Default::default(),
            account_to_upgrade: account,
            upgrade_to_lifetime_member: true,
            extensions: Default::default(),
        };
        let mut state = eval_state();
        AccountUpgradeEvaluator
            .evaluate(&mut db, &mut state, &Operation::AccountUpgrade(op), true)
            .unwrap();
        let upgraded = db.get::<AccountObject>(account_id).unwrap();
        assert!(upgraded.is_lifetime_member());
        assert_eq!(upgraded.lifetime_referrer, account);
    }
}
