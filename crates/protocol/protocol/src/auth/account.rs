//! Accounts, ported from `libraries/protocol/include/graphene/protocol/account.hpp`
//! and `libraries/protocol/account.cpp`.
//!
//! This module carries the account option block, the five account operations,
//! their fee parameters, and the name rules. The `extension<ext>` field of the
//! create and update operations is the `ext.hpp` encoding of optional members:
//! a count, then each present member's index and value.
//!
//! `account_create_operation::ext::buyback_options` belongs to
//! `buyback.hpp`, which `protocol-asset` will own; it is ported here because
//! the create operation serializes it.

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError,
};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw::pack_size;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use crate::types::config::{
    BLOCKCHAIN_PRECISION, HUNDRED_PERCENT, MAX_ACCOUNT_NAME_LENGTH, MIN_ACCOUNT_NAME_LENGTH,
    PROXY_TO_SELF_ACCOUNT, TEMP_ACCOUNT,
};
use crate::types::ids::{AccountId, AssetId};

use crate::auth::authority::Authority;
use crate::auth::compat::{
    assert_with, calculate_data_fee, optional_from_variant, optional_to_variant, Asset, Extension,
    ExtensionValue, Extensions, FlatSet, PublicKey, ShareType, VoidT,
};
use crate::auth::special_authority::{validate_special_authority, SpecialAuthority};
use crate::auth::vote::VoteIdType;

/// `is_valid_name`: the RFC 1035-style account name grammar of `account.cpp`.
///
/// Every dot-separated label is at least one character, starts with a
/// lowercase letter, ends with a letter or digit and holds only lowercase
/// letters, digits and `-`; the whole name is 1 to 63 bytes.
pub fn is_valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let len = bytes.len();
    if len < MIN_ACCOUNT_NAME_LENGTH {
        return false;
    }
    if len > MAX_ACCOUNT_NAME_LENGTH {
        return false;
    }
    let mut begin = 0;
    loop {
        let end = bytes[begin..]
            .iter()
            .position(|&b| b == b'.')
            .map(|offset| offset + begin)
            .unwrap_or(len);
        if end - begin < MIN_ACCOUNT_NAME_LENGTH {
            return false;
        }
        if !bytes[begin].is_ascii_lowercase() {
            return false;
        }
        if !(bytes[end - 1].is_ascii_lowercase() || bytes[end - 1].is_ascii_digit()) {
            return false;
        }
        if end >= begin + 2 {
            for &b in &bytes[begin + 1..end - 1] {
                if !(b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
                    return false;
                }
            }
        }
        if end == len {
            break;
        }
        begin = end + 1;
    }
    true
}

/// `is_cheap_name`: a name with a digit, `.`, `-` or `/` anywhere, or without
/// any vowel (`a`, `e`, `i`, `o`, `u`, `y`), avoids the premium fee.
pub fn is_cheap_name(name: &str) -> bool {
    let mut has_vowel = false;
    for &c in name.as_bytes() {
        if c.is_ascii_digit() {
            return true;
        }
        if c == b'.' || c == b'-' || c == b'/' {
            return true;
        }
        if matches!(c, b'a' | b'e' | b'i' | b'o' | b'u' | b'y') {
            has_vowel = true;
        }
    }
    !has_vowel
}

/// `graphene::protocol::account_options`: the fields the active authority may
/// update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountOptions {
    /// The key used for memos and other non-validated activities.
    pub memo_key: PublicKey,
    /// If not [`PROXY_TO_SELF_ACCOUNT`], this account's votes are ignored and
    /// the referenced account's votes are counted instead.
    pub voting_account: AccountId,
    /// How many witnesses this account wants appointed.
    pub num_witness: u16,
    /// How many committee members this account wants appointed.
    pub num_committee: u16,
    /// The vote ids this account votes for.
    pub votes: FlatSet<VoteIdType>,
    pub extensions: Extensions,
}

impl Default for AccountOptions {
    fn default() -> Self {
        AccountOptions {
            memo_key: PublicKey::default(),
            voting_account: PROXY_TO_SELF_ACCOUNT,
            num_witness: 0,
            num_committee: 0,
            votes: FlatSet::new(),
            extensions: Extensions::new(),
        }
    }
}

impl AccountOptions {
    pub fn new() -> Self {
        AccountOptions::default()
    }

    /// `is_voting()`.
    pub fn is_voting(&self) -> bool {
        self.voting_account != PROXY_TO_SELF_ACCOUNT || !self.votes.is_empty()
    }

    /// `num_committee_voted()`: zero when proxying, else the number of
    /// committee votes.
    pub fn num_committee_voted(&self) -> u16 {
        if self.voting_account != PROXY_TO_SELF_ACCOUNT {
            return 0;
        }
        self.votes
            .iter()
            .filter(|vote| vote.type_() == crate::auth::vote::VoteType::Committee.value())
            .count() as u16
    }

    /// `validate()`: there must be at least as many votes as the desired
    /// witness and committee counts.
    pub fn validate(&self) -> Result<(), Exception> {
        let mut needed_witnesses = self.num_witness;
        let mut needed_committee = self.num_committee;
        for vote in &self.votes {
            if vote.type_() == crate::auth::vote::VoteType::Witness.value()
                && needed_witnesses > 0
            {
                needed_witnesses -= 1;
            } else if vote.type_() == crate::auth::vote::VoteType::Committee.value()
                && needed_committee > 0
            {
                needed_committee -= 1;
            }
        }
        assert_with(
            needed_witnesses == 0 && needed_committee == 0,
            "May not specify fewer witnesses or committee members than the number voted for.",
        )
    }
}

impl Pack for AccountOptions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.memo_key.pack(stream, child)?;
        self.voting_account.pack(stream, child)?;
        self.num_witness.pack(stream, child)?;
        self.num_committee.pack(stream, child)?;
        self.votes.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AccountOptions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountOptions {
            memo_key: Unpack::unpack(stream, child)?,
            voting_account: Unpack::unpack(stream, child)?,
            num_witness: Unpack::unpack(stream, child)?,
            num_committee: Unpack::unpack(stream, child)?,
            votes: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountOptions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("memo_key", self.memo_key.to_variant(child)?)
            .set("voting_account", self.voting_account.to_variant(child)?)
            .set("num_witness", self.num_witness.to_variant(child)?)
            .set("num_committee", self.num_committee.to_variant(child)?)
            .set("votes", self.votes.to_variant(child)?)
            .set("extensions", self.extensions.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountOptions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut options = AccountOptions::default();
        if let Some(memo_key) = object.get("memo_key") {
            options.memo_key = PublicKey::from_variant(memo_key, child)?;
        }
        if let Some(voting_account) = object.get("voting_account") {
            options.voting_account = AccountId::from_variant(voting_account, child)?;
        }
        if let Some(num_witness) = object.get("num_witness") {
            options.num_witness = u16::from_variant(num_witness, child)?;
        }
        if let Some(num_committee) = object.get("num_committee") {
            options.num_committee = u16::from_variant(num_committee, child)?;
        }
        if let Some(votes) = object.get("votes") {
            options.votes = FlatSet::from_variant(votes, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            options.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(options)
    }
}

/// `graphene::protocol::buyback_account_options` from `buyback.hpp`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuybackAccountOptions {
    pub asset_to_buy: AssetId,
    pub asset_to_buy_issuer: AccountId,
    pub markets: FlatSet<AssetId>,
}

impl Pack for BuybackAccountOptions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.asset_to_buy.pack(stream, child)?;
        self.asset_to_buy_issuer.pack(stream, child)?;
        self.markets.pack(stream, child)
    }
}

impl Unpack for BuybackAccountOptions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BuybackAccountOptions {
            asset_to_buy: Unpack::unpack(stream, child)?,
            asset_to_buy_issuer: Unpack::unpack(stream, child)?,
            markets: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BuybackAccountOptions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("asset_to_buy", self.asset_to_buy.to_variant(child)?)
            .set(
                "asset_to_buy_issuer",
                self.asset_to_buy_issuer.to_variant(child)?,
            )
            .set("markets", self.markets.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for BuybackAccountOptions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut options = BuybackAccountOptions::default();
        if let Some(asset) = object.get("asset_to_buy") {
            options.asset_to_buy = AssetId::from_variant(asset, child)?;
        }
        if let Some(issuer) = object.get("asset_to_buy_issuer") {
            options.asset_to_buy_issuer = AccountId::from_variant(issuer, child)?;
        }
        if let Some(markets) = object.get("markets") {
            options.markets = FlatSet::from_variant(markets, child)?;
        }
        Ok(options)
    }
}

/// `account_create_operation::ext`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountCreateExt {
    pub null_ext: Option<VoidT>,
    pub owner_special_authority: Option<SpecialAuthority>,
    pub active_special_authority: Option<SpecialAuthority>,
    pub buyback_options: Option<BuybackAccountOptions>,
}

impl ExtensionValue for AccountCreateExt {
    const FIELD_NAMES: &'static [&'static str] = &[
        "null_ext",
        "owner_special_authority",
        "active_special_authority",
        "buyback_options",
    ];

    fn field_is_set(&self, index: usize) -> bool {
        match index {
            0 => self.null_ext.is_some(),
            1 => self.owner_special_authority.is_some(),
            2 => self.active_special_authority.is_some(),
            3 => self.buyback_options.is_some(),
            _ => false,
        }
    }

    fn pack_field<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        match index {
            // The visitor dereferences the optional, so the inner value is
            // packed without its own presence tag.
            0 => self.null_ext.unwrap_or_default().pack(stream, depth),
            1 => self
                .owner_special_authority
                .unwrap_or_default()
                .pack(stream, depth),
            2 => self
                .active_special_authority
                .unwrap_or_default()
                .pack(stream, depth),
            3 => self
                .buyback_options
                .as_ref()
                .cloned()
                .unwrap_or_default()
                .pack(stream, depth),
            _ => Ok(()),
        }
    }

    fn unpack_field<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError> {
        match index {
            0 => self.null_ext = Some(Unpack::unpack(stream, depth)?),
            1 => self.owner_special_authority = Some(Unpack::unpack(stream, depth)?),
            2 => self.active_special_authority = Some(Unpack::unpack(stream, depth)?),
            3 => self.buyback_options = Some(Unpack::unpack(stream, depth)?),
            _ => {}
        }
        Ok(())
    }

    fn reset_field(&mut self, index: usize) {
        match index {
            0 => self.null_ext = None,
            1 => self.owner_special_authority = None,
            2 => self.active_special_authority = None,
            3 => self.buyback_options = None,
            _ => {}
        }
    }

    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        match index {
            0 => optional_to_variant(&self.null_ext, max_depth),
            1 => optional_to_variant(&self.owner_special_authority, max_depth),
            2 => optional_to_variant(&self.active_special_authority, max_depth),
            3 => optional_to_variant(&self.buyback_options, max_depth),
            _ => Ok(None),
        }
    }

    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        match index {
            0 => self.null_ext = optional_from_variant(value, max_depth)?,
            1 => self.owner_special_authority = optional_from_variant(value, max_depth)?,
            2 => self.active_special_authority = optional_from_variant(value, max_depth)?,
            3 => self.buyback_options = optional_from_variant(value, max_depth)?,
            _ => {}
        }
        Ok(())
    }
}

/// `account_update_operation::ext`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountUpdateExt {
    pub null_ext: Option<VoidT>,
    pub owner_special_authority: Option<SpecialAuthority>,
    pub active_special_authority: Option<SpecialAuthority>,
}

impl ExtensionValue for AccountUpdateExt {
    const FIELD_NAMES: &'static [&'static str] = &[
        "null_ext",
        "owner_special_authority",
        "active_special_authority",
    ];

    fn field_is_set(&self, index: usize) -> bool {
        match index {
            0 => self.null_ext.is_some(),
            1 => self.owner_special_authority.is_some(),
            2 => self.active_special_authority.is_some(),
            _ => false,
        }
    }

    fn pack_field<W: Write + ?Sized>(
        &self,
        index: usize,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        match index {
            0 => self.null_ext.unwrap_or_default().pack(stream, depth),
            1 => self
                .owner_special_authority
                .unwrap_or_default()
                .pack(stream, depth),
            2 => self
                .active_special_authority
                .unwrap_or_default()
                .pack(stream, depth),
            _ => Ok(()),
        }
    }

    fn unpack_field<R: Read + ?Sized>(
        &mut self,
        index: usize,
        stream: &mut R,
        depth: u32,
    ) -> Result<(), PackError> {
        match index {
            0 => self.null_ext = Some(Unpack::unpack(stream, depth)?),
            1 => self.owner_special_authority = Some(Unpack::unpack(stream, depth)?),
            2 => self.active_special_authority = Some(Unpack::unpack(stream, depth)?),
            _ => {}
        }
        Ok(())
    }

    fn reset_field(&mut self, index: usize) {
        match index {
            0 => self.null_ext = None,
            1 => self.owner_special_authority = None,
            2 => self.active_special_authority = None,
            _ => {}
        }
    }

    fn field_to_variant(
        &self,
        index: usize,
        max_depth: u32,
    ) -> Result<Option<Variant>, VariantError> {
        match index {
            0 => optional_to_variant(&self.null_ext, max_depth),
            1 => optional_to_variant(&self.owner_special_authority, max_depth),
            2 => optional_to_variant(&self.active_special_authority, max_depth),
            _ => Ok(None),
        }
    }

    fn field_from_variant(
        &mut self,
        index: usize,
        value: &Variant,
        max_depth: u32,
    ) -> Result<(), VariantError> {
        match index {
            0 => self.null_ext = optional_from_variant(value, max_depth)?,
            1 => self.owner_special_authority = optional_from_variant(value, max_depth)?,
            2 => self.active_special_authority = optional_from_variant(value, max_depth)?,
            _ => {}
        }
        Ok(())
    }
}

/// `account_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountCreateFeeParams {
    pub basic_fee: u64,
    pub premium_fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for AccountCreateFeeParams {
    fn default() -> Self {
        AccountCreateFeeParams {
            basic_fee: 5 * BLOCKCHAIN_PRECISION,
            premium_fee: 2000 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: BLOCKCHAIN_PRECISION as u32,
        }
    }
}

impl Pack for AccountCreateFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.basic_fee.pack(stream, child)?;
        self.premium_fee.pack(stream, child)?;
        self.price_per_kbyte.pack(stream, child)
    }
}

impl Unpack for AccountCreateFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountCreateFeeParams {
            basic_fee: Unpack::unpack(stream, child)?,
            premium_fee: Unpack::unpack(stream, child)?,
            price_per_kbyte: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountCreateFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("basic_fee", self.basic_fee.to_variant(child)?)
            .set("premium_fee", self.premium_fee.to_variant(child)?)
            .set("price_per_kbyte", self.price_per_kbyte.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountCreateFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = AccountCreateFeeParams::default();
        if let Some(fee) = object.get("basic_fee") {
            params.basic_fee = u64::from_variant(fee, child)?;
        }
        if let Some(fee) = object.get("premium_fee") {
            params.premium_fee = u64::from_variant(fee, child)?;
        }
        if let Some(price) = object.get("price_per_kbyte") {
            params.price_per_kbyte = u32::from_variant(price, child)?;
        }
        Ok(params)
    }
}

/// `account_create_operation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountCreateOperation {
    pub fee: Asset,
    pub registrar: AccountId,
    pub referrer: AccountId,
    pub referrer_percent: u16,
    pub name: String,
    pub owner: Authority,
    pub active: Authority,
    pub options: AccountOptions,
    pub extensions: Extension<AccountCreateExt>,
}

impl AccountCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.registrar
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")?;
        assert_with(is_valid_name(&self.name), "invalid account name")?;
        assert_with(
            self.referrer_percent as i64 <= HUNDRED_PERCENT,
            "referrer percent is above 100%",
        )?;
        assert_with(self.owner.num_auths() != 0, "owner authority is empty")?;
        assert_with(
            self.owner.address_auths.is_empty(),
            "address authorities are not allowed",
        )?;
        assert_with(self.active.num_auths() != 0, "active authority is empty")?;
        assert_with(
            self.active.address_auths.is_empty(),
            "address authorities are not allowed",
        )?;
        assert_with(
            !self.owner.is_impossible(),
            "cannot create an account with an impossible owner authority threshold",
        )?;
        assert_with(
            !self.active.is_impossible(),
            "cannot create an account with an impossible active authority threshold",
        )?;
        self.options.validate()?;
        if let Some(special) = &self.extensions.value.owner_special_authority {
            validate_special_authority(special)?;
        }
        if let Some(special) = &self.extensions.value.active_special_authority {
            validate_special_authority(special)?;
        }
        if let Some(buyback) = &self.extensions.value.buyback_options {
            assert_with(
                self.extensions.value.owner_special_authority.is_none(),
                "buyback options can not be combined with a special owner authority",
            )?;
            assert_with(
                self.extensions.value.active_special_authority.is_none(),
                "buyback options can not be combined with a special active authority",
            )?;
            assert_with(
                self.owner == Authority::null_authority(),
                "buyback options require a null owner authority",
            )?;
            assert_with(
                self.active == Authority::null_authority(),
                "buyback options require a null active authority",
            )?;
            assert_with(!buyback.markets.is_empty(), "no markets to buy back in")?;
            for market in &buyback.markets {
                assert_with(
                    *market != buyback.asset_to_buy,
                    "an asset can not be a market for buying itself",
                )?;
            }
        }
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &AccountCreateFeeParams) -> Result<ShareType, Exception> {
        let mut core_fee_required = params.basic_fee;
        if !is_cheap_name(&self.name) {
            core_fee_required = params.premium_fee;
        }
        let packed = pack_size(self).map_err(|_| Exception::from_kind(ExceptionKind::Assert))?;
        let data_fee = calculate_data_fee(packed as u64, params.price_per_kbyte as u64)?;
        let total = core_fee_required
            .checked_add(data_fee)
            .ok_or_else(|| Exception::from_kind(ExceptionKind::Overflow))?;
        ShareType::try_from(total).map_err(|_| Exception::from_kind(ExceptionKind::Overflow))
    }

    /// `get_required_active_authorities()`.
    pub fn get_required_active_authorities(&self, authorities: &mut FlatSet<AccountId>) {
        // The registrar is required anyway as the fee payer, but insert it
        // here just to be sure.
        authorities.insert(self.registrar);
        if let Some(buyback) = &self.extensions.value.buyback_options {
            authorities.insert(buyback.asset_to_buy_issuer);
        }
    }
}

impl Pack for AccountCreateOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.registrar.pack(stream, child)?;
        self.referrer.pack(stream, child)?;
        self.referrer_percent.pack(stream, child)?;
        self.name.pack(stream, child)?;
        self.owner.pack(stream, child)?;
        self.active.pack(stream, child)?;
        self.options.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AccountCreateOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountCreateOperation {
            fee: Unpack::unpack(stream, child)?,
            registrar: Unpack::unpack(stream, child)?,
            referrer: Unpack::unpack(stream, child)?,
            referrer_percent: Unpack::unpack(stream, child)?,
            name: Unpack::unpack(stream, child)?,
            owner: Unpack::unpack(stream, child)?,
            active: Unpack::unpack(stream, child)?,
            options: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountCreateOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("registrar", self.registrar.to_variant(child)?)
            .set("referrer", self.referrer.to_variant(child)?)
            .set("referrer_percent", self.referrer_percent.to_variant(child)?)
            .set("name", self.name.to_variant(child)?)
            .set("owner", self.owner.to_variant(child)?)
            .set("active", self.active.to_variant(child)?)
            .set("options", self.options.to_variant(child)?)
            .set("extensions", self.extensions.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountCreateOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = AccountCreateOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(registrar) = object.get("registrar") {
            operation.registrar = AccountId::from_variant(registrar, child)?;
        }
        if let Some(referrer) = object.get("referrer") {
            operation.referrer = AccountId::from_variant(referrer, child)?;
        }
        if let Some(percent) = object.get("referrer_percent") {
            operation.referrer_percent = u16::from_variant(percent, child)?;
        }
        if let Some(name) = object.get("name") {
            operation.name = String::from_variant(name, child)?;
        }
        if let Some(owner) = object.get("owner") {
            operation.owner = Authority::from_variant(owner, child)?;
        }
        if let Some(active) = object.get("active") {
            operation.active = Authority::from_variant(active, child)?;
        }
        if let Some(options) = object.get("options") {
            operation.options = AccountOptions::from_variant(options, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = Extension::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

/// `account_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountUpdateFeeParams {
    pub fee: ShareType,
    pub price_per_kbyte: u32,
}

impl Default for AccountUpdateFeeParams {
    fn default() -> Self {
        AccountUpdateFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION as i64,
            price_per_kbyte: BLOCKCHAIN_PRECISION as u32,
        }
    }
}

impl Pack for AccountUpdateFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.price_per_kbyte.pack(stream, child)
    }
}

impl Unpack for AccountUpdateFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountUpdateFeeParams {
            fee: Unpack::unpack(stream, child)?,
            price_per_kbyte: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountUpdateFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("price_per_kbyte", self.price_per_kbyte.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountUpdateFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = AccountUpdateFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = ShareType::from_variant(fee, child)?;
        }
        if let Some(price) = object.get("price_per_kbyte") {
            params.price_per_kbyte = u32::from_variant(price, child)?;
        }
        Ok(params)
    }
}

/// `account_update_operation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AccountUpdateOperation {
    pub fee: Asset,
    pub account: AccountId,
    pub owner: Option<Authority>,
    pub active: Option<Authority>,
    pub new_options: Option<AccountOptions>,
    pub extensions: Extension<AccountUpdateExt>,
}

impl AccountUpdateOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `is_owner_update()`.
    pub fn is_owner_update(&self) -> bool {
        self.owner.is_some() || self.extensions.value.owner_special_authority.is_some()
    }

    /// `get_required_owner_authorities()`.
    pub fn get_required_owner_authorities(&self, authorities: &mut FlatSet<AccountId>) {
        if self.is_owner_update() {
            authorities.insert(self.account);
        }
    }

    /// `get_required_active_authorities()`.
    pub fn get_required_active_authorities(&self, authorities: &mut FlatSet<AccountId>) {
        if !self.is_owner_update() {
            authorities.insert(self.account);
        }
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.account != TEMP_ACCOUNT, "can not update the temp account")?;
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")?;
        assert_with(
            self.account != AccountId::default(),
            "can not update the null account",
        )?;

        let has_action = self.owner.is_some()
            || self.active.is_some()
            || self.new_options.is_some()
            || self.extensions.value.owner_special_authority.is_some()
            || self.extensions.value.active_special_authority.is_some();
        assert_with(has_action, "update operation has no action")?;

        if let Some(owner) = &self.owner {
            assert_with(owner.num_auths() != 0, "owner authority is empty")?;
            assert_with(
                owner.address_auths.is_empty(),
                "address authorities are not allowed",
            )?;
            assert_with(
                !owner.is_impossible(),
                "cannot update an account with an impossible owner authority threshold",
            )?;
        }
        if let Some(active) = &self.active {
            assert_with(active.num_auths() != 0, "active authority is empty")?;
            assert_with(
                active.address_auths.is_empty(),
                "address authorities are not allowed",
            )?;
            assert_with(
                !active.is_impossible(),
                "cannot update an account with an impossible active authority threshold",
            )?;
        }

        if let Some(options) = &self.new_options {
            options.validate()?;
        }
        if let Some(special) = &self.extensions.value.owner_special_authority {
            validate_special_authority(special)?;
        }
        if let Some(special) = &self.extensions.value.active_special_authority {
            validate_special_authority(special)?;
        }
        Ok(())
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &AccountUpdateFeeParams) -> Result<ShareType, Exception> {
        let mut core_fee_required = params.fee;
        if self.new_options.is_some() {
            let packed =
                pack_size(self).map_err(|_| Exception::from_kind(ExceptionKind::Assert))?;
            let data_fee = calculate_data_fee(packed as u64, params.price_per_kbyte as u64)?;
            core_fee_required = core_fee_required
                .checked_add(data_fee as i64)
                .ok_or_else(|| Exception::from_kind(ExceptionKind::Overflow))?;
        }
        Ok(core_fee_required)
    }
}

impl Pack for AccountUpdateOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.account.pack(stream, child)?;
        self.owner.pack(stream, child)?;
        self.active.pack(stream, child)?;
        self.new_options.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AccountUpdateOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountUpdateOperation {
            fee: Unpack::unpack(stream, child)?,
            account: Unpack::unpack(stream, child)?,
            owner: Unpack::unpack(stream, child)?,
            active: Unpack::unpack(stream, child)?,
            new_options: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountUpdateOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("account", self.account.to_variant(child)?);
        // fc's reflection visitor omits an invalid optional.
        if let Some(owner) = &self.owner {
            object.set("owner", owner.to_variant(child)?);
        }
        if let Some(active) = &self.active {
            object.set("active", active.to_variant(child)?);
        }
        if let Some(options) = &self.new_options {
            object.set("new_options", options.to_variant(child)?);
        }
        object.set("extensions", self.extensions.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountUpdateOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = AccountUpdateOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("account") {
            operation.account = AccountId::from_variant(account, child)?;
        }
        if let Some(owner) = object.get("owner") {
            operation.owner = Some(Authority::from_variant(owner, child)?);
        }
        if let Some(active) = object.get("active") {
            operation.active = Some(Authority::from_variant(active, child)?);
        }
        if let Some(options) = object.get("new_options") {
            operation.new_options = Some(AccountOptions::from_variant(options, child)?);
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = Extension::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

/// `account_whitelist_operation::account_listing`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AccountListing {
    /// No opinion is specified about this account.
    #[default]
    NoListing = 0x0,
    /// This account is whitelisted, but not blacklisted.
    WhiteListed = 0x1,
    /// This account is blacklisted, but not whitelisted.
    BlackListed = 0x2,
    /// This account is both whitelisted and blacklisted.
    WhiteAndBlackListed = 0x3,
}

impl AccountListing {
    pub fn value(self) -> u8 {
        self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            AccountListing::NoListing => "no_listing",
            AccountListing::WhiteListed => "white_listed",
            AccountListing::BlackListed => "black_listed",
            AccountListing::WhiteAndBlackListed => "white_and_black_listed",
        }
    }
}

/// `account_whitelist_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountWhitelistFeeParams {
    pub fee: ShareType,
}

impl Default for AccountWhitelistFeeParams {
    fn default() -> Self {
        AccountWhitelistFeeParams { fee: 300_000 }
    }
}

impl Pack for AccountWhitelistFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.fee.pack(stream, depth)
    }
}

impl Unpack for AccountWhitelistFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(AccountWhitelistFeeParams {
            fee: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for AccountWhitelistFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        object.set("fee", self.fee.to_variant(max_depth - 1)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountWhitelistFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut params = AccountWhitelistFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = ShareType::from_variant(fee, max_depth - 1)?;
        }
        Ok(params)
    }
}

/// `account_whitelist_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountWhitelistOperation {
    pub fee: Asset,
    /// The account specifying an opinion of another account.
    pub authorizing_account: AccountId,
    /// The account being opined about.
    pub account_to_list: AccountId,
    /// A bitfield of [`AccountListing`] values.
    pub new_listing: u8,
    pub extensions: Extensions,
}

impl AccountWhitelistOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.authorizing_account
    }

    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")?;
        assert_with(self.new_listing < 0x4, "invalid account listing")
    }
}

impl Pack for AccountWhitelistOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.authorizing_account.pack(stream, child)?;
        self.account_to_list.pack(stream, child)?;
        self.new_listing.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AccountWhitelistOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountWhitelistOperation {
            fee: Unpack::unpack(stream, child)?,
            authorizing_account: Unpack::unpack(stream, child)?,
            account_to_list: Unpack::unpack(stream, child)?,
            new_listing: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountWhitelistOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set(
                "authorizing_account",
                self.authorizing_account.to_variant(child)?,
            )
            .set("account_to_list", self.account_to_list.to_variant(child)?)
            .set("new_listing", self.new_listing.to_variant(child)?)
            .set("extensions", self.extensions.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountWhitelistOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = AccountWhitelistOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("authorizing_account") {
            operation.authorizing_account = AccountId::from_variant(account, child)?;
        }
        if let Some(account) = object.get("account_to_list") {
            operation.account_to_list = AccountId::from_variant(account, child)?;
        }
        if let Some(listing) = object.get("new_listing") {
            operation.new_listing = u8::from_variant(listing, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

/// `account_upgrade_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountUpgradeFeeParams {
    pub membership_annual_fee: u64,
    pub membership_lifetime_fee: u64,
}

impl Default for AccountUpgradeFeeParams {
    fn default() -> Self {
        AccountUpgradeFeeParams {
            membership_annual_fee: 2000 * BLOCKCHAIN_PRECISION,
            membership_lifetime_fee: 10000 * BLOCKCHAIN_PRECISION,
        }
    }
}

impl Pack for AccountUpgradeFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.membership_annual_fee.pack(stream, child)?;
        self.membership_lifetime_fee.pack(stream, child)
    }
}

impl Unpack for AccountUpgradeFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountUpgradeFeeParams {
            membership_annual_fee: Unpack::unpack(stream, child)?,
            membership_lifetime_fee: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountUpgradeFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("membership_annual_fee", self.membership_annual_fee.to_variant(child)?)
            .set(
                "membership_lifetime_fee",
                self.membership_lifetime_fee.to_variant(child)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountUpgradeFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut params = AccountUpgradeFeeParams::default();
        if let Some(fee) = object.get("membership_annual_fee") {
            params.membership_annual_fee = u64::from_variant(fee, child)?;
        }
        if let Some(fee) = object.get("membership_lifetime_fee") {
            params.membership_lifetime_fee = u64::from_variant(fee, child)?;
        }
        Ok(params)
    }
}

/// `account_upgrade_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountUpgradeOperation {
    pub fee: Asset,
    pub account_to_upgrade: AccountId,
    pub upgrade_to_lifetime_member: bool,
    pub extensions: Extensions,
}

impl AccountUpgradeOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.account_to_upgrade
    }

    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")
    }

    /// `calculate_fee(fee_params_t)`.
    pub fn calculate_fee(&self, params: &AccountUpgradeFeeParams) -> ShareType {
        if self.upgrade_to_lifetime_member {
            params.membership_lifetime_fee as ShareType
        } else {
            params.membership_annual_fee as ShareType
        }
    }
}

impl Pack for AccountUpgradeOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.account_to_upgrade.pack(stream, child)?;
        self.upgrade_to_lifetime_member.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AccountUpgradeOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountUpgradeOperation {
            fee: Unpack::unpack(stream, child)?,
            account_to_upgrade: Unpack::unpack(stream, child)?,
            upgrade_to_lifetime_member: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountUpgradeOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("account_to_upgrade", self.account_to_upgrade.to_variant(child)?)
            .set(
                "upgrade_to_lifetime_member",
                self.upgrade_to_lifetime_member.to_variant(child)?,
            )
            .set("extensions", self.extensions.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountUpgradeOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = AccountUpgradeOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("account_to_upgrade") {
            operation.account_to_upgrade = AccountId::from_variant(account, child)?;
        }
        if let Some(upgrade) = object.get("upgrade_to_lifetime_member") {
            operation.upgrade_to_lifetime_member = bool::from_variant(upgrade, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

/// `account_transfer_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountTransferFeeParams {
    pub fee: u64,
}

impl Default for AccountTransferFeeParams {
    fn default() -> Self {
        AccountTransferFeeParams {
            fee: 500 * BLOCKCHAIN_PRECISION,
        }
    }
}

impl Pack for AccountTransferFeeParams {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.fee.pack(stream, depth)
    }
}

impl Unpack for AccountTransferFeeParams {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(AccountTransferFeeParams {
            fee: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for AccountTransferFeeParams {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        object.set("fee", self.fee.to_variant(max_depth - 1)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountTransferFeeParams {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut params = AccountTransferFeeParams::default();
        if let Some(fee) = object.get("fee") {
            params.fee = u64::from_variant(fee, max_depth - 1)?;
        }
        Ok(params)
    }
}

/// `account_transfer_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccountTransferOperation {
    pub fee: Asset,
    pub account_id: AccountId,
    pub new_owner: AccountId,
    pub extensions: Extensions,
}

impl AccountTransferOperation {
    pub fn fee_payer(&self) -> AccountId {
        self.account_id
    }

    pub fn validate(&self) -> Result<(), Exception> {
        assert_with(self.fee.amount >= 0, "fee amount can not be negative")
    }
}

impl Pack for AccountTransferOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.account_id.pack(stream, child)?;
        self.new_owner.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AccountTransferOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AccountTransferOperation {
            fee: Unpack::unpack(stream, child)?,
            account_id: Unpack::unpack(stream, child)?,
            new_owner: Unpack::unpack(stream, child)?,
            extensions: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AccountTransferOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("fee", self.fee.to_variant(child)?)
            .set("account_id", self.account_id.to_variant(child)?)
            .set("new_owner", self.new_owner.to_variant(child)?)
            .set("extensions", self.extensions.to_variant(child)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for AccountTransferOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let child = max_depth - 1;
        let object = value.get_object()?;
        let mut operation = AccountTransferOperation::default();
        if let Some(fee) = object.get("fee") {
            operation.fee = Asset::from_variant(fee, child)?;
        }
        if let Some(account) = object.get("account_id") {
            operation.account_id = AccountId::from_variant(account, child)?;
        }
        if let Some(owner) = object.get("new_owner") {
            operation.new_owner = AccountId::from_variant(owner, child)?;
        }
        if let Some(extensions) = object.get("extensions") {
            operation.extensions = FlatSet::from_variant(extensions, child)?;
        }
        Ok(operation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::special_authority::{NoSpecialAuthority, TopHoldersSpecialAuthority};
    use fc_io::raw::{pack, unpack};
    use crate::types::config::NULL_ACCOUNT;

    fn key(byte: u8) -> PublicKey {
        let mut data = [0u8; 33];
        data[0] = 0x02;
        data[32] = byte;
        PublicKey::new(data)
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64) -> Asset {
        Asset::new(amount, AssetId::default())
    }

    fn simple_authority() -> Authority {
        let mut authority = Authority::with_threshold(1);
        authority.add_key_authority(key(1), 1);
        authority
    }

    #[test]
    fn names_follow_the_rfc_1035_grammar() {
        for valid in ["a", "abc", "a-b", "a.b", "ab.cd", "x1.y2", "a0", "abc-123"] {
            assert!(is_valid_name(valid), "{valid} should be valid");
        }
        for invalid in [
            "",
            "A",
            "Abc",
            "-abc",
            "abc-",
            "a..b",
            "a.",
            ".a",
            "a_b",
            "1abc",
            "abc ",
            &"a".repeat(64),
        ] {
            assert!(!is_valid_name(invalid), "{invalid:?} should be invalid");
        }
        assert!(is_valid_name(&"a".repeat(63)));
    }

    #[test]
    fn cheap_names_match_the_cpp() {
        for cheap in ["abc123", "a1", "a.b", "a-b", "a/b", "bcdfg"] {
            assert!(is_cheap_name(cheap), "{cheap} should be cheap");
        }
        for expensive in ["abc", "hello", "aeiou", "bob", "xyz"] {
            assert!(!is_cheap_name(expensive), "{expensive} should be expensive");
        }
    }

    #[test]
    fn options_defaults_and_voting_flags() {
        let options = AccountOptions::default();
        assert_eq!(options.voting_account, PROXY_TO_SELF_ACCOUNT);
        assert!(!options.is_voting());
        assert_eq!(options.num_committee_voted(), 0);

        let mut options = options;
        options.votes.insert(VoteIdType::with_type(
            crate::auth::vote::VoteType::Committee,
            1,
        ));
        options.votes.insert(VoteIdType::with_type(
            crate::auth::vote::VoteType::Witness,
            2,
        ));
        assert!(options.is_voting());
        assert_eq!(options.num_committee_voted(), 1);
        options.voting_account = account(1);
        assert_eq!(options.num_committee_voted(), 0);
        assert!(options.is_voting());
    }

    #[test]
    fn options_validate_counts_votes() {
        use crate::auth::vote::VoteType;

        let mut options = AccountOptions::default();
        options.validate().unwrap();

        options.num_witness = 1;
        assert!(options.validate().is_err());
        options
            .votes
            .insert(VoteIdType::with_type(VoteType::Witness, 1));
        options.validate().unwrap();

        options.num_committee = 2;
        assert!(options.validate().is_err());
        options
            .votes
            .insert(VoteIdType::with_type(VoteType::Committee, 2));
        assert!(options.validate().is_err()); // only one committee vote
        options
            .votes
            .insert(VoteIdType::with_type(VoteType::Committee, 3));
        options.validate().unwrap();
    }

    #[test]
    fn options_wire_format_and_round_trip() {
        let mut options = AccountOptions::default();
        options.memo_key = key(5);
        options.num_witness = 0x0102;
        options.num_committee = 3;
        options
            .votes
            .insert(VoteIdType::with_type(crate::auth::vote::VoteType::Witness, 1));
        let bytes = pack(&options).unwrap();

        let mut expected = key(5).key_data.to_vec();
        expected.push(5); // voting account instance
        expected.extend_from_slice(&[0x02, 0x01]); // num_witness LE
        expected.extend_from_slice(&[3, 0]); // num_committee LE
        expected.extend_from_slice(&[1]); // one vote
        expected.extend_from_slice(&(1u32 << 8 | 1).to_le_bytes()); // witness 1
        expected.push(0); // no extensions
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<AccountOptions>(&bytes).unwrap(), options);

        let variant = options.to_variant(2).unwrap();
        assert_eq!(AccountOptions::from_variant(&variant, 2).unwrap(), options);
    }

    #[test]
    fn create_operation_validates_the_cpp_rules() {
        let mut operation = AccountCreateOperation {
            name: String::from("nathan"),
            owner: simple_authority(),
            active: simple_authority(),
            ..AccountCreateOperation::default()
        };
        operation.validate().unwrap();

        operation.fee.amount = -1;
        assert!(operation.validate().is_err());
        operation.fee.amount = 0;
        operation.name = String::from("Bad");
        assert!(operation.validate().is_err());
        operation.name = String::from("nathan");
        operation.referrer_percent = HUNDRED_PERCENT as u16 + 1;
        assert!(operation.validate().is_err());
        operation.referrer_percent = 0;
        operation.owner = Authority::default();
        assert!(operation.validate().is_err());
        operation.owner = simple_authority();
        operation.active = Authority::with_threshold(1); // no members
        assert!(operation.validate().is_err());
        operation.active = simple_authority();
        operation.owner.weight_threshold = 2; // impossible
        assert!(operation.validate().is_err());
        operation.owner.weight_threshold = 1;
        operation.validate().unwrap();
    }

    #[test]
    fn create_operation_buyback_rules() {
        let mut operation = AccountCreateOperation {
            name: String::from("nathan"),
            owner: Authority::null_authority(),
            active: Authority::null_authority(),
            ..AccountCreateOperation::default()
        };
        let mut buyback = BuybackAccountOptions {
            asset_to_buy: AssetId::new(1).unwrap(),
            asset_to_buy_issuer: account(3),
            markets: [AssetId::new(2).unwrap()].into_iter().collect(),
        };
        operation.extensions.value.buyback_options = Some(buyback.clone());
        operation.validate().unwrap();

        let mut authorities = FlatSet::new();
        operation.get_required_active_authorities(&mut authorities);
        assert!(authorities.contains(&account(3)));

        buyback.markets.clear();
        operation.extensions.value.buyback_options = Some(buyback.clone());
        assert!(operation.validate().is_err());

        buyback.markets.insert(buyback.asset_to_buy);
        operation.extensions.value.buyback_options = Some(buyback);
        assert!(operation.validate().is_err());

        operation.extensions.value.buyback_options = None;
        operation.owner = simple_authority();
        operation.active = simple_authority();
        operation.validate().unwrap();
    }

    #[test]
    fn create_operation_fee_depends_on_the_name_and_size() {
        let params = AccountCreateFeeParams::default();
        let mut operation = AccountCreateOperation {
            name: String::from("abc123"), // cheap
            owner: simple_authority(),
            active: simple_authority(),
            ..AccountCreateOperation::default()
        };
        let cheap = operation.calculate_fee(&params).unwrap();
        operation.name = String::from("abcdef"); // has vowels, no digits: premium
        let premium = operation.calculate_fee(&params).unwrap();
        assert!(premium > cheap);
        let packed = pack_size(&operation).unwrap() as u64;
        let expected = params.premium_fee
            + (packed as u128 * params.price_per_kbyte as u128 / 1024) as u64;
        assert_eq!(premium, expected as i64);
    }

    #[test]
    fn update_operation_owner_active_checks() {
        let mut operation = AccountUpdateOperation {
            account: account(7),
            ..AccountUpdateOperation::default()
        };
        assert!(operation.validate().is_err()); // no action

        operation.active = Some(simple_authority());
        operation.validate().unwrap();
        assert!(!operation.is_owner_update());
        let mut owners = FlatSet::new();
        operation.get_required_owner_authorities(&mut owners);
        assert!(owners.is_empty());
        let mut actives = FlatSet::new();
        operation.get_required_active_authorities(&mut actives);
        assert_eq!(actives, [account(7)].into_iter().collect());

        operation.owner = Some(simple_authority());
        assert!(operation.is_owner_update());
        let mut owners = FlatSet::new();
        operation.get_required_owner_authorities(&mut owners);
        assert_eq!(owners, [account(7)].into_iter().collect());
        let mut actives = FlatSet::new();
        operation.get_required_active_authorities(&mut actives);
        assert!(actives.is_empty());

        // A special owner authority also counts as an owner update.
        operation.owner = None;
        operation.active = None;
        operation.extensions.value.owner_special_authority =
            Some(SpecialAuthority::NoSpecialAuthority(NoSpecialAuthority));
        assert!(operation.is_owner_update());
        operation.validate().unwrap();

        operation.extensions.value.owner_special_authority = None;
        operation.new_options = Some(AccountOptions::default());
        operation.validate().unwrap();

        operation.account = TEMP_ACCOUNT;
        assert!(operation.validate().is_err());
        operation.account = AccountId::default();
        assert!(operation.validate().is_err());
    }

    #[test]
    fn update_fee_charges_data_only_for_new_options() {
        let params = AccountUpdateFeeParams::default();
        let operation = AccountUpdateOperation {
            account: account(1),
            active: Some(simple_authority()),
            ..AccountUpdateOperation::default()
        };
        assert_eq!(operation.calculate_fee(&params).unwrap(), params.fee);

        let with_options = AccountUpdateOperation {
            new_options: Some(AccountOptions::default()),
            ..operation
        };
        let fee = with_options.calculate_fee(&params).unwrap();
        assert!(fee > params.fee);
    }

    #[test]
    fn whitelist_operation_limits_listing() {
        let mut operation = AccountWhitelistOperation::default();
        operation.validate().unwrap();
        operation.new_listing = 3;
        operation.validate().unwrap();
        operation.new_listing = 4;
        assert!(operation.validate().is_err());
        operation.new_listing = 0;
        operation.fee.amount = -5;
        assert!(operation.validate().is_err());
        assert_eq!(AccountWhitelistFeeParams::default().fee, 300_000);
    }

    #[test]
    fn upgrade_operation_fee_and_validation() {
        let params = AccountUpgradeFeeParams::default();
        let mut operation = AccountUpgradeOperation::default();
        assert_eq!(
            operation.calculate_fee(&params),
            params.membership_annual_fee as i64
        );
        operation.upgrade_to_lifetime_member = true;
        assert_eq!(
            operation.calculate_fee(&params),
            params.membership_lifetime_fee as i64
        );
        operation.validate().unwrap();
        operation.fee.amount = -1;
        assert!(operation.validate().is_err());
    }

    #[test]
    fn transfer_operation_validates_the_fee() {
        let mut operation = AccountTransferOperation::default();
        operation.validate().unwrap();
        operation.fee.amount = -1;
        assert!(operation.validate().is_err());
        assert_eq!(
            AccountTransferFeeParams::default().fee,
            500 * BLOCKCHAIN_PRECISION
        );
    }

    #[test]
    fn create_extensions_encode_member_indices() {
        let mut operation = AccountCreateOperation {
            name: String::from("nathan"),
            owner: simple_authority(),
            active: simple_authority(),
            ..AccountCreateOperation::default()
        };
        operation.extensions.value.active_special_authority =
            Some(SpecialAuthority::TopHolders(TopHoldersSpecialAuthority {
                asset: AssetId::new(300).unwrap(),
                num_top_holders: 2,
            }));
        let bytes = pack(&operation).unwrap();

        // The extensions are the last field: count 1, member index 2,
        // special authority tag 1, asset 300 (LEB128), holder count.
        assert_eq!(
            &bytes[bytes.len() - 6..],
            &[1, 2, 1, 0xac, 0x02, 2]
        );
        let back = unpack::<AccountCreateOperation>(&bytes).unwrap();
        assert_eq!(back, operation);
        assert_eq!(
            back.extensions.value.active_special_authority,
            operation.extensions.value.active_special_authority
        );

        let variant = operation.to_variant(10).unwrap();
        assert_eq!(
            AccountCreateOperation::from_variant(&variant, 10).unwrap(),
            operation
        );
    }

    #[test]
    fn extension_unpack_rejects_unknown_members() {
        // The default operation ends with the extension count 0. Replace it
        // with one member whose index no field has.
        let operation = AccountCreateOperation::default();
        let mut packed = pack(&operation).unwrap();
        let extension_offset = packed.len() - 1;
        assert_eq!(packed[extension_offset], 0);
        packed[extension_offset] = 1; // one extension member
        packed.push(9); // unknown member index
        assert!(unpack::<AccountCreateOperation>(&packed).is_err());
    }

    #[test]
    fn extension_variant_forms() {
        use fc_base::variant::{FromVariant, ToVariant, Variant};

        let extension: Extension<AccountUpdateExt> = Extension::default();
        assert!(extension
            .to_variant(6)
            .unwrap()
            .identical(&MutableVariantObject::new().as_variant()));
        assert_eq!(
            Extension::<AccountUpdateExt>::from_variant(&Variant::Null, 6).unwrap(),
            extension
        );
        assert_eq!(
            Extension::<AccountUpdateExt>::from_variant(&Variant::Array(vec![]), 6).unwrap(),
            extension
        );
        // A non-empty array is rejected.
        assert!(Extension::<AccountUpdateExt>::from_variant(
            &Variant::Array(vec![Variant::Uint64(0)]),
            6
        )
        .is_err());

        let mut with_null = Extension::<AccountUpdateExt>::default();
        with_null.value.null_ext = Some(VoidT);
        let variant = with_null.to_variant(6).unwrap();
        assert!(variant.get_object().unwrap().get("null_ext").is_some());
        assert_eq!(
            Extension::<AccountUpdateExt>::from_variant(&variant, 6).unwrap(),
            with_null
        );
        // A null member resets the optional, it does not become Some.
        let null_member = MutableVariantObject::with("null_ext", Variant::Null).as_variant();
        assert_eq!(
            Extension::<AccountUpdateExt>::from_variant(&null_member, 6).unwrap(),
            Extension::default()
        );
        // An unknown member is an error.
        let unknown = MutableVariantObject::with("nope", Variant::Uint64(1)).as_variant();
        assert!(Extension::<AccountUpdateExt>::from_variant(&unknown, 6).is_err());
    }

    #[test]
    fn extension_null_member_encodes_a_tag_with_no_body() {
        let operation = AccountUpdateOperation {
            extensions: Extension {
                value: AccountUpdateExt {
                    null_ext: Some(VoidT),
                    ..AccountUpdateExt::default()
                },
            },
            ..AccountUpdateOperation::default()
        };
        let bytes = pack(&operation).unwrap();
        // The extensions are the last field: count 1, member index 0.
        assert_eq!(&bytes[bytes.len() - 2..], &[1, 0]);
        assert_eq!(unpack::<AccountUpdateOperation>(&bytes).unwrap(), operation);
    }

    #[test]
    fn operations_round_trip_through_variants() {
        let mut create = AccountCreateOperation {
            name: String::from("nathan"),
            owner: simple_authority(),
            active: simple_authority(),
            extensions: Extension {
                value: AccountCreateExt {
                    null_ext: Some(VoidT),
                    owner_special_authority: Some(SpecialAuthority::NoSpecialAuthority(
                        NoSpecialAuthority,
                    )),
                    ..AccountCreateExt::default()
                },
            },
            ..AccountCreateOperation::default()
        };
        create.fee = asset(100);
        create.referrer = account(2);
        create.options = AccountOptions::default();
        let variant = create.to_variant(10).unwrap();
        assert_eq!(AccountCreateOperation::from_variant(&variant, 10).unwrap(), create);

        let update = AccountUpdateOperation {
            fee: asset(1),
            account: account(3),
            owner: Some(simple_authority()),
            active: None,
            new_options: Some(AccountOptions::default()),
            extensions: Extension {
                value: AccountUpdateExt {
                    active_special_authority: Some(SpecialAuthority::TopHolders(
                        TopHoldersSpecialAuthority::default(),
                    )),
                    ..AccountUpdateExt::default()
                },
            },
        };
        let variant = update.to_variant(10).unwrap();
        assert_eq!(AccountUpdateOperation::from_variant(&variant, 10).unwrap(), update);

        let whitelist = AccountWhitelistOperation {
            fee: asset(2),
            authorizing_account: account(4),
            account_to_list: NULL_ACCOUNT,
            new_listing: 3,
            extensions: Extensions::new(),
        };
        let variant = whitelist.to_variant(10).unwrap();
        assert_eq!(
            AccountWhitelistOperation::from_variant(&variant, 10).unwrap(),
            whitelist
        );

        let upgrade = AccountUpgradeOperation {
            fee: asset(3),
            account_to_upgrade: account(5),
            upgrade_to_lifetime_member: true,
            extensions: Extensions::new(),
        };
        let variant = upgrade.to_variant(10).unwrap();
        assert_eq!(
            AccountUpgradeOperation::from_variant(&variant, 10).unwrap(),
            upgrade
        );

        let transfer = AccountTransferOperation {
            fee: asset(4),
            account_id: account(6),
            new_owner: account(7),
            extensions: Extensions::new(),
        };
        let variant = transfer.to_variant(10).unwrap();
        assert_eq!(
            AccountTransferOperation::from_variant(&variant, 10).unwrap(),
            transfer
        );
    }
}

