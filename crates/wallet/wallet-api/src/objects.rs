//! Chain objects as the wallet sees them.
//!
//! The C++ wallet keeps full `graphene::chain` objects (`account_object`,
//! `asset_object`, `limit_order_object`, ...) and serializes them through
//! `FC_REFLECT`. This port keeps their JSON form in a [`VariantObject`] and
//! reads the fields the wallet needs, so the wallet file stays byte-for-byte
//! the same shape as the C++ one, without duplicating the chain's evaluation
//! types. `reflect_util.cpp`'s runtime field access is [`JsonObject::get`].
//!
//! Field names and formatting come from `asset_object::amount_from_string`,
//! `asset_object::amount_to_string` and `asset_object::amount_to_pretty_string`.

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::VariantObject;
use protocol::asset::asset::Asset;
use protocol::auth::account::AccountOptions;
use protocol::auth::vote::VoteIdType;
use protocol::types::address::Address;
use protocol::types::ids::{AccountId, BalanceId, CommitteeMemberId, VestingBalanceId, WitnessId};
use protocol::types::public_key::PublicKeyType;

use crate::error::{WalletError, WalletResult};

/// The depth the C++ passes as `GRAPHENE_MAX_NESTED_OBJECTS`.
pub const MAX_DEPTH: u32 = 200;

/// Runtime field access, as `reflect_util.hpp`'s `reflector` does with
/// `FC_REFLECT` field names.
pub trait JsonObject {
    /// The wrapped JSON object.
    fn as_object(&self) -> &VariantObject;

    /// The wrapped JSON object, mutably.
    fn as_object_mut(&mut self) -> &mut VariantObject;

    /// A field by its C++ name.
    fn get(&self, field: &str) -> Option<&Variant> {
        self.as_object().get(field)
    }

    /// A required field by its C++ name.
    fn field(&self, field: &str) -> WalletResult<&Variant> {
        self.get(field)
            .ok_or_else(|| WalletError::InvalidWalletFile(format!("missing field '{field}'")))
    }

    /// A required string field.
    fn field_string(&self, field: &str) -> WalletResult<String> {
        Ok(self.field(field)?.as_string()?)
    }

    /// A required integer field.
    fn field_u64(&self, field: &str) -> WalletResult<u64> {
        let value = self.field(field)?;
        Ok(match value {
            Variant::Uint64(number) => *number,
            Variant::Int64(number) => *number as u64,
            _ => value.as_uint64()?,
        })
    }
}

/// Defines a JSON-backed object wrapper with the standard conversions.
#[macro_export]
macro_rules! json_object {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Default)]
        pub struct $name(pub fc_base::variant_object::VariantObject);

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                self.0.as_variant().identical(&other.0.as_variant())
            }
        }

        impl $name {
            /// Wrap a JSON object.
            pub fn new(object: fc_base::variant_object::VariantObject) -> Self {
                Self(object)
            }

            /// Read from the object's JSON form.
            pub fn from_variant(value: &fc_base::variant::Variant) -> $crate::error::WalletResult<Self> {
                use fc_base::variant::FromVariant;
                Ok(Self(fc_base::variant_object::VariantObject::from_variant(
                    value,
                    $crate::objects::MAX_DEPTH,
                )?))
            }
        }

        impl $crate::objects::JsonObject for $name {
            fn as_object(&self) -> &fc_base::variant_object::VariantObject {
                &self.0
            }

            fn as_object_mut(&mut self) -> &mut fc_base::variant_object::VariantObject {
                &mut self.0
            }
        }

        impl fc_base::variant::ToVariant for $name {
            fn to_variant(&self, max_depth: u32) -> Result<fc_base::variant::Variant, fc_base::variant::VariantError> {
                self.0.to_variant(max_depth)
            }
        }

        impl fc_base::variant::FromVariant for $name {
            fn from_variant(
                value: &fc_base::variant::Variant,
                max_depth: u32,
            ) -> Result<Self, fc_base::variant::VariantError> {
                Ok(Self(fc_base::variant_object::VariantObject::from_variant(value, max_depth)?))
            }
        }
    };
}

json_object! {
    /// `graphene::chain::account_object`.
    AccountObject
}

json_object! {
    /// `graphene::chain::asset_object`.
    AssetObject
}

json_object! {
    /// `graphene::chain::extended_asset_object`: an asset plus its bitasset data.
    ExtendedAssetObject
}

json_object! {
    /// `graphene::chain::limit_order_object`.
    LimitOrderObject
}

json_object! {
    /// `graphene::chain::call_order_object`.
    CallOrderObject
}

json_object! {
    /// `graphene::chain::force_settlement_object`.
    ForceSettlementObject
}

json_object! {
    /// `graphene::chain::collateral_bid_object`.
    CollateralBidObject
}

json_object! {
    /// `graphene::app::full_account`.
    FullAccountObject
}

json_object! {
    /// `graphene::app::order_book`.
    OrderBookObject
}

json_object! {
    /// `graphene::app::market_history::bucket_object`.
    BucketObject
}

json_object! {
    /// `graphene::chain::operation_history_object`.
    OperationHistoryObject
}

json_object! {
    /// `graphene::chain::signed_block`.
    BlockObject
}

json_object! {
    /// `graphene::chain::balance_object`: a genesis balance.
    BalanceObject
}

json_object! {
    /// `graphene::chain::vesting_balance_object`.
    VestingBalanceObject
}

json_object! {
    /// `graphene::chain::witness_object`.
    WitnessObject
}

json_object! {
    /// `graphene::chain::committee_member_object`.
    CommitteeMemberObject
}

impl AccountObject {
    /// `account_object::id`, `1.2.x`.
    pub fn id(&self) -> WalletResult<String> {
        self.field_string("id")
    }

    /// `account_object::name`.
    pub fn name(&self) -> WalletResult<String> {
        self.field_string("name")
    }

    /// `account_object::options.memo_key`.
    pub fn memo_key(&self) -> WalletResult<PublicKeyType> {
        let options = self.field("options")?;
        let key = options.index_key("memo_key")?.as_string()?;
        PublicKeyType::from_base58(&key)
            .map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// The keys of `authority`.
    fn authority_keys(&self, field: &str) -> WalletResult<Vec<PublicKeyType>> {
        let authority = self.field(field)?;
        let object = authority.get_object()?;
        let mut result = Vec::new();
        if let Some(entries) = object.get("key_auths") {
            for entry in entries.get_array()? {
                let pair = entry.get_array()?;
                let text = pair
                    .first()
                    .ok_or_else(|| WalletError::InvalidWalletFile("empty key_auths entry".into()))?
                    .as_string()?;
                result.push(
                    PublicKeyType::from_base58(&text)
                        .map_err(|error| WalletError::Parse(error.to_string()))?,
                );
            }
        }
        Ok(result)
    }

    /// `account_object::owner.get_keys()`.
    pub fn owner_keys(&self) -> WalletResult<Vec<PublicKeyType>> {
        self.authority_keys("owner")
    }

    /// `account_object::active.get_keys()`.
    pub fn active_keys(&self) -> WalletResult<Vec<PublicKeyType>> {
        self.authority_keys("active")
    }

    /// `account_object::statistics`.
    pub fn statistics(&self) -> WalletResult<String> {
        self.field_string("statistics")
    }

    /// `account_object::is_lifetime_member()`: the membership expires at the
    /// maximum time.
    pub fn is_lifetime_member(&self) -> WalletResult<bool> {
        let text = self.field_string("membership_expiration_date")?;
        Ok(crate::time::parse_iso_time(&text)? == u32::MAX)
    }

    /// Every key the account controls, as `import_key` collects them into a
    /// `flat_set` (so duplicates collapse).
    pub fn all_keys(&self) -> WalletResult<Vec<PublicKeyType>> {
        let mut keys = self.active_keys()?;
        keys.extend(self.owner_keys()?);
        keys.push(self.memo_key()?);
        let mut seen = Vec::new();
        for key in keys {
            if !seen.contains(&key) {
                seen.push(key);
            }
        }
        Ok(seen)
    }

    /// `account_object::options`, as the protocol type the update operation
    /// carries.
    pub fn options(&self) -> WalletResult<AccountOptions> {
        Ok(AccountOptions::from_variant(self.field("options")?, MAX_DEPTH)?)
    }
}

impl BalanceObject {
    /// `balance_object::id`, `1.15.x`.
    pub fn id(&self) -> WalletResult<BalanceId> {
        BalanceId::parse(&self.field_string("id")?)
            .map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// `balance_object::owner`.
    pub fn owner(&self) -> WalletResult<Address> {
        Address::parse(&self.field_string("owner")?)
            .map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// `balance_object::balance`.
    pub fn balance(&self) -> WalletResult<Asset> {
        Ok(Asset::from_variant(self.field("balance")?, MAX_DEPTH)?)
    }

    /// `balance_object::available(now)`: the whole balance, or what the
    /// optional linear vesting policy allows at `now`.
    pub fn available(&self, now: u32) -> WalletResult<Asset> {
        let balance = self.balance()?;
        match self.get("vesting_policy") {
            None | Some(Variant::Null) => Ok(balance),
            Some(policy) => linear_vesting_available(policy.get_object()?, balance, now),
        }
    }
}

/// `linear_vesting_policy::get_allowed_withdraw`.
fn linear_vesting_available(
    params: &VariantObject,
    balance: Asset,
    now: u32,
) -> WalletResult<Asset> {
    let begin = params
        .index("begin_timestamp")
        .and_then(|value| value.as_string())?;
    let begin = crate::time::parse_iso_time(&begin)?;
    let cliff = params.index("vesting_cliff_seconds")?.as_uint64()? as u32;
    let duration = params
        .index("vesting_duration_seconds")?
        .as_uint64()? as u32;
    let begin_balance = params.index("begin_balance")?.as_int64()?;
    if now > begin {
        let elapsed = now - begin;
        if elapsed >= cliff {
            let total_vested: i64 = if elapsed < duration {
                let vested = i128::from(begin_balance)
                    .saturating_mul(i128::from(elapsed))
                    / i128::from(duration);
                vested.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
            } else {
                begin_balance
            };
            let withdrawn_already = begin_balance.saturating_sub(balance.amount.value());
            let allowed = total_vested.saturating_sub(withdrawn_already).max(0);
            return Ok(Asset::new(allowed, balance.asset_id));
        }
    }
    Ok(Asset::new(0, balance.asset_id))
}

impl VestingBalanceObject {
    /// `vesting_balance_object::owner`.
    pub fn owner(&self) -> WalletResult<AccountId> {
        AccountId::parse(&self.field_string("owner")?)
            .map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// `vesting_balance_object::balance`.
    pub fn balance(&self) -> WalletResult<Asset> {
        Ok(Asset::from_variant(self.field("balance")?, MAX_DEPTH)?)
    }
}

impl WitnessObject {
    /// `witness_object::id`, `1.6.x`.
    pub fn id(&self) -> WalletResult<WitnessId> {
        WitnessId::parse(&self.field_string("id")?)
            .map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// `witness_object::vote_id`.
    pub fn vote_id(&self) -> WalletResult<VoteIdType> {
        Ok(VoteIdType::from_variant(self.field("vote_id")?, MAX_DEPTH)?)
    }

    /// `witness_object::pay_vb`.
    pub fn pay_vb(&self) -> WalletResult<Option<VestingBalanceId>> {
        match self.get("pay_vb") {
            None | Some(Variant::Null) => Ok(None),
            Some(value) => Ok(Some(
                VestingBalanceId::parse(&value.as_string()?)
                    .map_err(|error| WalletError::Parse(error.to_string()))?,
            )),
        }
    }
}

impl CommitteeMemberObject {
    /// `committee_member_object::id`, `1.5.x`.
    pub fn id(&self) -> WalletResult<CommitteeMemberId> {
        CommitteeMemberId::parse(&self.field_string("id")?)
            .map_err(|error| WalletError::Parse(error.to_string()))
    }

    /// `committee_member_object::vote_id`.
    pub fn vote_id(&self) -> WalletResult<VoteIdType> {
        Ok(VoteIdType::from_variant(self.field("vote_id")?, MAX_DEPTH)?)
    }
}

impl AssetObject {
    /// `asset_object::id`, `1.3.x`.
    pub fn id(&self) -> WalletResult<String> {
        self.field_string("id")
    }

    /// `asset_object::symbol`.
    pub fn symbol(&self) -> WalletResult<String> {
        self.field_string("symbol")
    }

    /// `asset_object::precision`.
    pub fn precision(&self) -> WalletResult<u8> {
        let precision = self.field_u64("precision")?;
        u8::try_from(precision).map_err(|_| {
            WalletError::InvalidWalletFile(format!("asset precision {precision} does not fit u8"))
        })
    }

    /// `asset_object::issuer`.
    pub fn issuer(&self) -> WalletResult<String> {
        self.field_string("issuer")
    }

    /// `asset_object::options`.
    pub fn options(&self) -> WalletResult<&VariantObject> {
        Ok(self.field("options")?.get_object()?)
    }

    /// `asset_object::dynamic_asset_data_id`.
    pub fn dynamic_asset_data_id(&self) -> WalletResult<String> {
        self.field_string("dynamic_asset_data_id")
    }

    /// `asset_object::bitasset_data_id`, when the asset is market issued.
    pub fn bitasset_data_id(&self) -> Option<String> {
        self.get("bitasset_data_id")
            .and_then(|value| value.as_string().ok())
            .filter(|text| !text.is_empty())
    }

    /// `asset_object::is_market_issued()`.
    pub fn is_market_issued(&self) -> bool {
        self.bitasset_data_id().is_some()
    }

    /// `asset::scaled_precision(precision)`.
    pub fn scaled_precision(&self) -> WalletResult<i64> {
        scaled_precision(self.precision()?)
    }

    /// An amount of this asset from its numeric value.
    pub fn amount(&self, value: i64) -> WalletResult<Asset> {
        Ok(Asset::new(value, asset_id(self)?))
    }

    /// `asset_object::amount_from_string`.
    pub fn amount_from_string(&self, amount_string: &str) -> WalletResult<Asset> {
        let mut negative_found = false;
        let mut decimal_found = false;
        for character in amount_string.chars() {
            if character.is_ascii_digit() {
                continue;
            }
            if character == '-' && !negative_found {
                negative_found = true;
                continue;
            }
            if character == '.' && !decimal_found {
                decimal_found = true;
                continue;
            }
            return Err(WalletError::InvalidArgument(format!(
                "invalid amount '{amount_string}'"
            )));
        }

        let scale = self.scaled_precision()?;
        let decimal_pos = amount_string.find('.').unwrap_or(amount_string.len());
        let lhs = &amount_string[negative_found as usize..decimal_pos];
        let mut satoshis: i64 = 0;
        if !lhs.is_empty() {
            let whole: i64 = lhs
                .parse()
                .map_err(|_| WalletError::InvalidArgument(format!("invalid amount '{amount_string}'")))?;
            satoshis = whole
                .checked_mul(scale)
                .ok_or_else(|| WalletError::InvalidArgument("amount overflows".into()))?;
        }
        if decimal_found {
            let max_rhs_size = scale.to_string().len() - 1;
            let mut rhs = amount_string[decimal_pos + 1..].to_string();
            if rhs.len() > max_rhs_size {
                return Err(WalletError::Assert(format!(
                    "amount '{amount_string}' has more decimals than the asset's precision"
                )));
            }
            while rhs.len() < max_rhs_size {
                rhs.push('0');
            }
            if !rhs.is_empty() {
                let fraction: i64 = rhs
                    .parse()
                    .map_err(|_| WalletError::InvalidArgument(format!("invalid amount '{amount_string}'")))?;
                satoshis = satoshis
                    .checked_add(fraction)
                    .ok_or_else(|| WalletError::InvalidArgument("amount overflows".into()))?;
            }
        }
        const MAX_SHARE_SUPPLY: i64 = 1000000000000000;
        if satoshis > MAX_SHARE_SUPPLY {
            return Err(WalletError::Assert("amount exceeds max share supply".into()));
        }
        if negative_found {
            satoshis = -satoshis;
        }
        self.amount(satoshis)
    }

    /// `asset_object::amount_to_string`.
    pub fn amount_to_string(&self, amount: Asset) -> WalletResult<String> {
        let scale = self.scaled_precision()?;
        let mut result = (amount.amount.value() / scale).to_string();
        let decimals = (amount.amount.value() % scale).abs();
        if decimals != 0 {
            if amount.amount.value() < 0 && result == "0" {
                result = "-0".to_string();
            }
            let fraction = (scale + decimals).to_string();
            result.push('.');
            result.push_str(&fraction[1..]);
        }
        Ok(result)
    }

    /// `asset_object::amount_to_pretty_string`.
    pub fn amount_to_pretty_string(&self, amount: Asset) -> WalletResult<String> {
        Ok(format!("{} {}", self.amount_to_string(amount)?, self.symbol()?))
    }
}

/// `asset::scaled_precision`: 10^precision, for precision below 19.
pub fn scaled_precision(precision: u8) -> WalletResult<i64> {
    if precision >= 19 {
        return Err(WalletError::Assert(format!(
            "asset precision {precision} is too large"
        )));
    }
    Ok(10i64.pow(precision as u32))
}

/// The `asset_id` of an asset object.
pub fn asset_id(asset: &AssetObject) -> WalletResult<protocol::types::ids::AssetId> {
    let id = asset.id()?;
    protocol::types::ids::AssetId::parse(&id).map_err(|error| WalletError::Parse(error.to_string()))
}

impl OperationHistoryObject {
    /// `operation_history_object::id`, `1.11.x`.
    pub fn id(&self) -> WalletResult<String> {
        self.field_string("id")
    }

    /// `operation_history_object::op`.
    pub fn op(&self) -> WalletResult<&Variant> {
        self.field("op")
    }

    /// `operation_history_object::block_num`.
    pub fn block_num(&self) -> WalletResult<u32> {
        Ok(self.field_u64("block_num")? as u32)
    }

    /// `operation_history_object::block_time`.
    pub fn block_time(&self) -> WalletResult<String> {
        match self.field("block_time")? {
            Variant::String(text) => Ok(text.clone()),
            other => Ok(other.as_string()?),
        }
    }

    /// `operation_history_object::trx_in_block`.
    pub fn trx_in_block(&self) -> WalletResult<u32> {
        Ok(self.field_u64("trx_in_block")? as u32)
    }
}

impl FullAccountObject {
    /// `full_account::account`.
    pub fn account(&self) -> WalletResult<AccountObject> {
        AccountObject::from_variant(self.field("account")?)
    }
}

impl OrderBookObject {
    /// `order_book::base`.
    pub fn base(&self) -> WalletResult<AssetObject> {
        AssetObject::from_variant(self.field("base")?)
    }

    /// `order_book::quote`.
    pub fn quote(&self) -> WalletResult<AssetObject> {
        AssetObject::from_variant(self.field("quote")?)
    }

    /// `order_book::bids`.
    pub fn bids(&self) -> WalletResult<Vec<LimitOrderObject>> {
        self.field("bids")?
            .get_array()?
            .iter()
            .map(LimitOrderObject::from_variant)
            .collect()
    }

    /// `order_book::asks`.
    pub fn asks(&self) -> WalletResult<Vec<LimitOrderObject>> {
        self.field("asks")?
            .get_array()?
            .iter()
            .map(LimitOrderObject::from_variant)
            .collect()
    }
}

impl BlockObject {
    /// `signed_block::transaction_ids`.
    pub fn transaction_ids(&self) -> WalletResult<Vec<String>> {
        self.field("transaction_ids")?
            .get_array()?
            .iter()
            .map(|value| Ok(value.as_string()?))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant_object::MutableVariantObject;

    fn asset_object(precision: u64, symbol: &str) -> AssetObject {
        let mut object = MutableVariantObject::new();
        object.set("id", Variant::string("1.3.0"));
        object.set("symbol", Variant::string(symbol));
        object.set("precision", Variant::uint64(precision));
        object.set("issuer", Variant::string("1.2.0"));
        object.set("options", MutableVariantObject::new().as_variant());
        object.set("dynamic_asset_data_id", Variant::string("2.3.0"));
        AssetObject(object.into())
    }

    #[test]
    fn amount_strings_match_the_cpp_formatting() {
        let bts = asset_object(5, "BTS");
        assert_eq!(
            bts.amount_from_string("1.5").unwrap(),
            Asset::new(150000, asset_id(&bts).unwrap())
        );
        assert_eq!(
            bts.amount_from_string("-0.00001").unwrap(),
            Asset::new(-1, asset_id(&bts).unwrap())
        );
        assert_eq!(
            bts.amount_to_string(Asset::new(123456, asset_id(&bts).unwrap()))
                .unwrap(),
            "1.23456"
        );
        assert_eq!(
            bts.amount_to_string(Asset::new(-1, asset_id(&bts).unwrap()))
                .unwrap(),
            "-0.00001"
        );
        assert_eq!(
            bts.amount_to_pretty_string(Asset::new(100000, asset_id(&bts).unwrap()))
                .unwrap(),
            "1 BTS"
        );
    }

    #[test]
    fn amount_from_string_rejects_more_decimals_than_precision() {
        let bts = asset_object(2, "BTS");
        assert!(matches!(
            bts.amount_from_string("1.234"),
            Err(WalletError::Assert(_))
        ));
        assert!(matches!(
            bts.amount_from_string("1x"),
            Err(WalletError::InvalidArgument(_))
        ));
    }

    #[test]
    fn account_accessors_read_the_reflected_fields() {
        let mut object = MutableVariantObject::new();
        object.set("id", Variant::string("1.2.17"));
        object.set("name", Variant::string("alice"));
        let mut options = MutableVariantObject::new();
        options.set(
            "memo_key",
            Variant::string("BTS6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV"),
        );
        object.set("options", options.as_variant());
        let account = AccountObject(object.into());
        assert_eq!(account.id().unwrap(), "1.2.17");
        assert_eq!(account.name().unwrap(), "alice");
    }
}
